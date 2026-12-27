//! The layout is an optimization, never a trust root. Both manifests are
//! pinned by their respective releases. Validate every assembled chunk and
//! the entire staged archive against the normal signed release before activation.
use super::*;

#[cfg(test)]
mod tests;

const MAX_LAYOUT: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub(super) enum Source {
    Old(u64),
    Literal(usize),
    Network,
}

struct Span {
    start: u64,
    end: u64,
    source: Source,
}

pub(super) struct Plan {
    old: Mutex<File>,
    layout: Vec<u8>,
    spans: Vec<Span>,
}

fn field<'a>(data: &mut &'a [u8]) -> Option<&'a [u8]> {
    let n = u32::from_le_bytes(data.get(..4)?.try_into().ok()?) as usize;
    let (bytes, rest) = data[4..].split_at_checked(n)?;
    *data = rest;
    Some(bytes)
}

pub(super) fn prepare(
    active: &Release,
    old: &File,
    release: &Release,
    agent: &ureq::Agent,
    origin: &str,
    key: &[u8; 32],
) -> Option<Plan> {
    // Old Workers and releases without a layout retain the fixed-chunk path.
    let ticket = challenge(agent, origin).ok()?;
    let sha = &release.sha;
    let mut r = agent
        .post(format!("{origin}/layout"))
        .header("X-Challenge", &ticket)
        .header("X-Release", sha)
        .header("X-Proof", sign_request(key, &format!("PE2DE/layout/1\n{ticket}\n{sha}")))
        .send_empty()
        .ok()?;
    if r.status() != 200 {
        return None;
    }
    let layout = r.body_mut().with_config().limit(MAX_LAYOUT).read_to_vec().ok()?;
    Plan::new(active, old, release, layout)
}

impl Plan {
    fn new(active: &Release, file: &File, release: &Release, layout: Vec<u8>) -> Option<Self> {
        let mut data = layout.strip_prefix(format!("PE2DE-LAYOUT-1\n{}\n", release.sha).as_bytes())?;
        let manifest = field(&mut data)?;
        if manifest.len() > 4 * 1024 * 1024 || format!("{:x}", Sha256::digest(manifest)) != release.manifest {
            return None;
        }
        let header = format!("PE2DE-HD\t{}\n", release.version());
        let (items, _) = assets(None, std::str::from_utf8(manifest).ok()?, &header).ok()?;

        let mut archive = Archive::new(io::BufReader::new(file.try_clone().ok()?)).ok()?;
        let original = read_manifest(&mut archive, &active.manifest).ok()?;
        let header = format!("PE2DE-HD\t{}\n", active.version());
        let (previous, _) = assets(Some(&archive), &original, &header).ok()?;
        let mut offsets = BTreeMap::new();
        let len = file.metadata().ok()?.len();
        for item in previous {
            let member = archive
                .by_index_with_options(item.index, zip::read::ZipReadOptions::new().enforce_header_consistency(true))
                .ok()?;
            let base = member.data_start()?;
            if member.compression() == zip::CompressionMethod::Stored && base.checked_add(item.size)? <= len {
                offsets.insert((item.hash, item.size), base);
            }
        }

        let mut cursor = 0u64;
        let mut spans: Vec<Span> = Vec::new();
        for item in items {
            let gap = field(&mut data)?;
            let literal = layout.len() - data.len() - gap.len();
            let start = cursor.checked_add(gap.len() as u64)?;
            let end = start.checked_add(item.size)?;
            if end > release.size {
                return None;
            }
            let reuse = offsets.get(&(item.hash, item.size));
            // Include intervening ZIP headers in contiguous new data. Thousands
            // of adjacent conversions should cost one request per chunk.
            if reuse.is_none()
                && let Some(last) = spans.last_mut()
                && matches!(last.source, Source::Network)
            {
                last.end = end;
            } else {
                spans.push(Span { start: cursor, end: start, source: Source::Literal(literal) });
                spans.push(Span { start, end, source: reuse.copied().map_or(Source::Network, Source::Old) });
            }
            cursor = end;
        }
        if cursor.checked_add(data.len() as u64)? != release.size
            || !spans.iter().any(|s| matches!(s.source, Source::Old(_)))
        {
            return None;
        }
        spans.push(Span { start: cursor, end: release.size, source: Source::Literal(layout.len() - data.len()) });
        Some(Self { old: Mutex::new(file.try_clone().ok()?), layout, spans })
    }

    // Offsets can start mid-entry after a pause, or at a 32 MiB boundary.
    pub(super) fn piece(&self, at: u64, limit: u64) -> (Source, u64) {
        let span = &self.spans[self.spans.partition_point(|s| s.end <= at)];
        let delta = at - span.start;
        let source = match span.source {
            Source::Old(n) => Source::Old(n + delta),
            Source::Literal(n) => Source::Literal(n + delta as usize),
            Source::Network => Source::Network,
        };
        (source, span.end.min(limit))
    }

    pub(super) fn network_bytes(&self, mut at: u64, end: u64) -> u64 {
        let mut bytes = 0;
        while at < end {
            let (source, next) = self.piece(at, end);
            if matches!(source, Source::Network) {
                bytes += next - at;
            }
            at = next;
        }
        bytes
    }

    pub(super) fn copy(&self, source: Source, buf: &mut [u8]) -> io::Result<()> {
        match source {
            Source::Old(base) => {
                let mut file = self.old.lock().unwrap();
                file.seek(SeekFrom::Start(base))?;
                file.read_exact(buf)
            }
            Source::Literal(base) => {
                buf.copy_from_slice(&self.layout[base..base + buf.len()]);
                Ok(())
            }
            Source::Network => unreachable!(),
        }
    }
}
