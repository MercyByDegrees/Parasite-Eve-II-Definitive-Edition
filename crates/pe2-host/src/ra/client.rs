//! Single-owner Casual client. Only owned HTTP data crosses threads.
use std::{
    collections::VecDeque,
    ffi::{CStr, CString, c_char, c_int, c_void},
    ptr::{self, NonNull},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread,
    time::Duration,
};

const RAM_SIZE: usize = 0x20_0400;
const ENDPOINT: &str = "https://retroachievements.org/dorequest.php";
const FORM: &str = "application/x-www-form-urlencoded";

// Deliberately no Debug implementation. Login carries a private token.
pub enum Event {
    Login(String, String),
    /// Title, existing account unlocks, total core achievements.
    Loaded(String, u32, u32),
    Error(String),
    /// Start the artwork request with the achievement ID and its public badge name.
    Pending(u32, String),
    /// Confirmed title, description, points and matching achievement ID.
    Awarded(String, String, u32, u32),
    Duplicate,
    Unsaved,
    Retrying,
    Synced,
    Notice(String),
    MediaChanged,
}

type Native = *mut c_void;
type Callback = unsafe extern "C" fn(*const c_void, *mut c_void);

unsafe extern "C" {
    fn pe2_ra_create() -> Native;
    fn pe2_ra_login(client: Native, user: *const c_char, secret: *const c_char, is_token: c_int);
    fn pe2_ra_load(client: Native, hash: *const c_char);
    fn pe2_ra_change_media(client: Native, hash: *const c_char);
    fn pe2_ra_complete(
        client: Native,
        media_lookup: c_int,
        award: u32,
        callback: Callback,
        data: *mut c_void,
        status: c_int,
        body: *const c_char,
        length: usize,
    );
    fn rc_client_get_user_agent_clause(client: Native, buffer: *mut c_char, size: usize) -> usize;
    fn rc_client_set_userdata(client: Native, data: *mut c_void);
    fn rc_client_do_frame(client: Native);
    fn rc_client_idle(client: Native);
    fn rc_client_destroy(client: Native);
}

struct Request {
    form: Vec<u8>,
    reply: Sender<Option<Response>>,
}

struct Response {
    status: u16,
    body: CString,
}

struct Pending {
    media_lookup: bool,
    award: u32,
    callback: Callback,
    data: *mut c_void,
    response: Receiver<Option<Response>>,
}

struct State {
    requests: Sender<Request>,
    pending: VecDeque<Pending>,
    events: Vec<Event>,
}

// Borrowed only while the owner is inside rc_client, including any nested
// callbacks. No stored pointers to the movable Client or to a previous frame.
struct Context<'a> {
    state: &'a mut State,
    ram: Option<&'a [u8]>,
}

pub struct Client {
    native: NonNull<c_void>, // !Send + !Sync
    state: State,
    stopping: Arc<AtomicBool>,
}

impl Client {
    pub fn new() -> Result<Self, String> {
        let (client, requests, user_agent) = Self::init()?;
        let stopping = client.stopping.clone();
        thread::Builder::new()
            .name("ra-https".into())
            .spawn(move || {
                let agent = https_agent(user_agent);
                for request in requests {
                    if stopping.load(Ordering::Acquire) {
                        break;
                    }
                    let _ = request.reply.send(post(&agent, &request.form));
                }
            })
            .map_err(|_| "Could not start RetroAchievements transport.")?;
        Ok(client)
    }

    fn init() -> Result<(Self, Receiver<Request>, String), String> {
        let native = NonNull::new(unsafe { pe2_ra_create() }).ok_or("Could not start RetroAchievements.")?;
        let (requests, rx) = mpsc::channel();
        let client = Self {
            native,
            state: State { requests, pending: VecDeque::new(), events: Vec::new() },
            stopping: Arc::new(AtomicBool::new(false)),
        };
        let mut suffix = [0u8; 128];
        let len = unsafe { rc_client_get_user_agent_clause(native.as_ptr(), suffix.as_mut_ptr().cast(), suffix.len()) };
        let suffix = suffix
            .get(..len)
            .and_then(|s| std::str::from_utf8(s).ok())
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or("Invalid RetroAchievements client version.")?;
        Ok((client, rx, format!("PE2DE/{} (Windows) {suffix}", crate::launcher_update::VERSION)))
    }

    fn call(&mut self, ram: Option<&[u8]>, run: impl FnOnce(Native)) {
        let mut context = Context { state: &mut self.state, ram };
        let client = self.native.as_ptr();
        // No library calls on the transport thread. All callbacks are synchronous
        // with one of these calls, even when completing asynchronous requests.
        unsafe { rc_client_set_userdata(client, ptr::from_mut(&mut context).cast()) };
        run(client);
        unsafe { rc_client_set_userdata(client, ptr::null_mut()) };
    }

    pub fn login(&mut self, user: &str, secret: &str, is_token: bool) {
        let (Ok(user), Ok(secret)) = (CString::new(user), CString::new(secret)) else {
            self.state.events.push(Event::Error("Invalid RetroAchievements login input.".into()));
            return;
        };
        self.call(None, |client| unsafe { pe2_ra_login(client, user.as_ptr(), secret.as_ptr(), is_token.into()) });
    }

    pub fn load(&mut self, hash: &str) {
        self.disc(hash, pe2_ra_load);
    }

    pub fn change_media(&mut self, hash: &str) {
        self.disc(hash, pe2_ra_change_media);
    }

    fn disc(&mut self, hash: &str, start: unsafe extern "C" fn(Native, *const c_char)) {
        if hash.len() != 32 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            self.state.events.push(Event::Error("Invalid RetroAchievements disc hash.".into()));
            return;
        }
        let mut terminated = [0u8; 33];
        terminated[..32].copy_from_slice(hash.as_bytes());
        self.call(None, |client| unsafe { start(client, terminated.as_ptr().cast()) });
    }

    fn complete(&mut self, pending: Pending, response: Option<Response>) {
        let (status, body) = match &response {
            Some(response) => (i32::from(response.status), response.body.as_c_str()),
            None => (0, c"Request unavailable"),
        };
        let award = if self.stopping.load(Ordering::Acquire) { 0 } else { pending.award };
        self.call(None, |client| unsafe {
            pe2_ra_complete(
                client,
                pending.media_lookup.into(),
                award,
                pending.callback,
                pending.data,
                status,
                body.as_ptr(),
                body.to_bytes().len(),
            );
        });
    }

    pub fn tick(&mut self, ram: Option<&[u8]>) -> Vec<Event> {
        while let Some(pending) = self.state.pending.front() {
            let response = match pending.response.try_recv() {
                Ok(response) => response,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => None,
            };
            let pending = self.state.pending.pop_front().unwrap();
            self.complete(pending, response);
        }
        if let Some(bytes) = ram.filter(|bytes| bytes.len() == RAM_SIZE) {
            self.call(Some(bytes), |client| unsafe { rc_client_do_frame(client) });
        } else {
            if ram.is_some() {
                self.state.events.push(Event::Error("Invalid PlayStation memory snapshot.".into()));
            }
            self.call(None, |client| unsafe { rc_client_idle(client) });
        }
        std::mem::take(&mut self.state.events)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        // The server callback owns native allocations. Complete it exactly once
        // before destruction, without waiting for a potentially slow socket.
        while let Some(pending) = self.state.pending.pop_front() {
            self.complete(pending, None);
        }
        unsafe { rc_client_destroy(self.native.as_ptr()) };
    }
}

fn https_agent(user_agent: String) -> ureq::Agent {
    https_agent_with_timeout(user_agent, Duration::from_secs(20))
}

pub(super) fn https_agent_with_timeout(user_agent: String, timeout: Duration) -> ureq::Agent {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    ureq::Agent::config_builder()
        .https_only(true)
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_connect(Some(timeout.min(Duration::from_secs(5))))
        .timeout_global(Some(timeout))
        .user_agent(user_agent)
        .build()
        .into()
}

fn post(agent: &ureq::Agent, form: &[u8]) -> Option<Response> {
    let mut response = agent.post(ENDPOINT).header("Content-Type", FORM).send(form).ok()?;
    let status = response.status();
    if status.is_redirection() {
        return None;
    }
    let bytes = response.body_mut().with_config().limit(8 * 1024 * 1024).read_to_vec().ok()?;
    Some(Response { status: status.as_u16(), body: CString::new(bytes).ok()? })
}

// Accept only the pinned client's wire formats. Require an explicit Casual
// flag, a disc hash and exactly one of each field on all session operations.
// Never allow a leaderboard request, arbitrary method, URL or redirect.
#[derive(Debug, PartialEq)]
enum Operation {
    Read,
    Media,
    Session,
    Ping,
    Award(u32),
}

fn operation(url: &[u8], content_type: &[u8], form: &[u8]) -> Option<Operation> {
    if url != ENDPOINT.as_bytes() || content_type != FORM.as_bytes() {
        return None;
    }
    let fields = std::str::from_utf8(form).ok()?.split('&').map(|f| f.split_once('=')).collect::<Option<Vec<_>>>()?;
    if fields.iter().any(|(_, v)| v.is_empty()) {
        return None;
    }
    let hash = |s: &str| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let number = |s: &str| s.parse::<u32>().ok().is_some_and(|n| n > 0);
    match fields.as_slice() {
        [("r", "login2"), ("u", _), ("t" | "p", _)] => Some(Operation::Read),
        [("r", "achievementsets"), ("u", _), ("t", _), ("m", m)] if hash(m) => Some(Operation::Read),
        [("r", "gameid"), ("m", m)] if hash(m) => Some(Operation::Media),
        [("r", "startsession"), ("u", _), ("t", _), ("g", g), ("h", "0"), ("m", m), ("l", _)]
            if number(g) && hash(m) =>
        {
            Some(Operation::Session)
        }
        [("r", "ping"), ("u", _), ("t", _), ("g", g), ("h", "0"), ("x", x)]
        | [("r", "ping"), ("u", _), ("t", _), ("g", g), ("m", _), ("h", "0"), ("x", x)]
            if number(g) && hash(x) =>
        {
            Some(Operation::Ping)
        }
        [("r", "awardachievement"), ("u", _), ("t", _), ("a", a), ("h", "0"), ("m", m), tail @ ..]
            if number(a) && hash(m) =>
        {
            match tail {
                [("v", v)] if hash(v) => (),
                [("o", o), ("v", v)] if number(o) && hash(v) => (),
                _ => return None,
            }
            a.parse::<u32>().ok().filter(|id| *id < 101000001).map(Operation::Award)
        }
        _ => None,
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn pe2_ra_request(
    ctx: *mut c_void,
    url: *const c_char,
    content_type: *const c_char,
    form: *const c_char,
    callback: Callback,
    data: *mut c_void,
) {
    // The request strings are borrowed only until this function returns.
    let Some(context) = (unsafe { ctx.cast::<Context>().as_mut() }) else {
        // No owner is available during destruction. Never enqueue work here.
        unsafe { pe2_ra_complete(ptr::null_mut(), 0, 0, callback, data, 0, c"".as_ptr(), 0) };
        return;
    };
    let (reply, response) = mpsc::channel();
    let mut pending = Pending { media_lookup: false, award: 0, callback, data, response };
    if !url.is_null() && !content_type.is_null() && !form.is_null() {
        let (url, content_type, form) =
            unsafe { (CStr::from_ptr(url), CStr::from_ptr(content_type), CStr::from_ptr(form)) };
        if let Some(op) = operation(url.to_bytes(), content_type.to_bytes(), form.to_bytes()) {
            pending.media_lookup = op == Operation::Media;
            if let Operation::Award(id) = op {
                pending.award = id;
            }
            let _ = context.state.requests.send(Request { form: form.to_bytes().to_owned(), reply });
        }
    }
    context.state.pending.push_back(pending);
    // A denied request or failed worker drops the sender. tick will deliver
    // a generic client failure through the same path as an HTTPS error.
}

#[unsafe(no_mangle)]
unsafe extern "C" fn pe2_ra_event(
    ctx: *mut c_void,
    kind: c_int,
    text: *const c_char,
    token: *const c_char,
    earned: u32,
    total: u32,
) {
    let Some(context) = (unsafe { ctx.cast::<Context>().as_mut() }) else { return }; // destruction
    let copy = |s: *const c_char| {
        if s.is_null() { String::new() } else { unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned() }
    };
    context.state.events.push(match kind {
        0 => Event::Login(copy(text), copy(token)),
        1 => Event::Loaded(copy(text), earned, total),
        2 => Event::Error(copy(text)),
        3 => Event::Awarded(copy(text), copy(token), earned, total),
        4 => Event::MediaChanged,
        5 => Event::Notice(copy(text)),
        6 => Event::Pending(earned, copy(text)),
        7 => Event::Unsaved,
        8 => Event::Retrying,
        9 => Event::Synced,
        10 => Event::Duplicate,
        _ => return,
    });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn pe2_ra_read(ctx: *mut c_void, address: u32, buffer: *mut u8, count: u32) -> u32 {
    let Some(context) = (unsafe { ctx.cast::<Context>().as_ref() }) else { return 0 };
    let (start, length) = (address as usize, count as usize);
    if buffer.is_null() || start >= RAM_SIZE || length > RAM_SIZE - start {
        return 0;
    }
    if let Some(ram) = context.ram {
        // tick accepts only complete snapshots. The library provides a writable
        // destination of count bytes, separate from this immutable slice.
        unsafe { ptr::copy_nonoverlapping(ram.as_ptr().add(start), buffer, length) };
    } else if length == 1 {
        // When loading before the first frame, rc_client probes mapped addresses
        // with one-byte reads. No frame is ever evaluated on these probe values.
        unsafe { buffer.write(0) };
    } else {
        return 0;
    }
    count
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
