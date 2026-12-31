//! What Setup says about the chosen disc images. Every known release of the
//! game is recognized, but only the US discs run or unlock the HD Pack, so
//! only they pass a check.
use super::Lang;
use crate::disc::iso9660::{PairProblem, Region, boot_executable, check_pair, identify_pe2};
use std::path::Path;

/// The release and disc (0: the first) an image is, if it is the game's.
pub(super) type Found = Option<(Region, usize)>;

/// Reads `path` as disc `slot`: what it is, and whether it can be played there.
pub(super) fn check_disc(path: &str, slot: usize, lang: Lang) -> (Found, Result<(), String>) {
    if path.trim().is_empty() {
        return (None, Err(lang.t("No image chosen.", "Nenhuma imagem escolhida.").into()));
    }
    // A relative path (a portable setup's) is from the data folder, as the
    // game reads it (config.rs), not from wherever the launcher started.
    let path = Path::new(path.trim());
    let path = if path.is_relative() { crate::paths::user_dir().join(path) } else { path.to_path_buf() };
    match crate::disc::open(&path).and_then(|mut image| boot_executable(image.as_mut())) {
        Ok((name, _)) => judge(&name, slot, lang),
        Err(e) => (None, Err(e.to_string())),
    }
}

fn judge(name: &str, slot: usize, lang: Lang) -> (Found, Result<(), String>) {
    let found = identify_pe2(name);
    let result = match found {
        Some((Region::Usa, n)) if n == slot => Ok(()),
        Some((region, n)) if n == slot => Err(format!("{} {}", lang.t("Found.", "Encontrado."), region.label())),
        Some((region, n)) => {
            Err(format!("{} {} ({}).", lang.t("This is disc", "Este é o disco"), n + 1, region.label()))
        }
        None => Err(format!("{} ({name}).", lang.t("Not Parasite Eve II (USA)", "Não é o Parasite Eve II (USA)"))),
    };
    (found, result)
}

/// Whether the game can start. Disc 2 may be left empty, except under a
/// launcher that supplies both, but one that is chosen must be right.
pub(super) fn playable(ok: [bool; 2], second_empty: bool, managed: bool) -> bool {
    ok[0] && (ok[1] || (second_empty && !managed))
}

/// The first release found that cannot be played yet.
pub(super) fn unsupported(found: [Found; 2]) -> Option<Region> {
    found.into_iter().flatten().map(|f| f.0).find(|r| *r != Region::Usa)
}

/// What is wrong with the images together, or with their release.
pub(super) fn note(found: [Found; 2], lang: Lang) -> Option<String> {
    if let [Some(one), Some(two)] = found {
        match check_pair(one, two) {
            Ok(_) => {}
            Err(PairProblem::Mixed(a, b)) => {
                return Some(format!(
                    "{} ({}, {}). {}",
                    lang.t("These discs are from different releases", "Estes discos são de versões diferentes"),
                    a.label(),
                    b.label(),
                    lang.t("Choose both US discs.", "Escolha os dois discos dos EUA."),
                ));
            }
            Err(PairProblem::Reversed) => {
                return Some(lang.t("Discs 1 and 2 are swapped.", "Os discos 1 e 2 estão trocados.").into());
            }
            Err(PairProblem::SameDisc(n)) => {
                return Some(format!("{} {}.", lang.t("Both images are disc", "As duas imagens são do disco"), n + 1));
            }
        }
    }
    unsupported(found).map(|region| {
        format!(
            "Parasite Eve II ({}): {}",
            region.label(),
            lang.t(
                "Choose US discs to play. Import text from this pair in Settings > General > Game language.",
                "Escolha discos dos EUA para jogar. Importe o texto deste par em Configurações > Geral > Idioma do jogo.",
            )
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_us_discs_in_their_own_slot_pass() {
        for (slot, name) in ["SLUS_010.42", "SLUS_010.55"].into_iter().enumerate() {
            assert_eq!(judge(name, slot, Lang::En), (Some((Region::Usa, slot)), Ok(())));
            assert_eq!(judge(name, 1 - slot, Lang::En).1, Err(format!("This is disc {} (USA).", slot + 1)));
        }
        let (found, result) = judge("SLES_025.58", 0, Lang::En);
        assert_eq!(found, Some((Region::PalEn, 0)));
        assert_eq!(result, Err("Found. PAL English".into()));
        let (found, result) = judge("SLUS_006.62", 0, Lang::En);
        assert_eq!(found, None);
        assert_eq!(result, Err("Not Parasite Eve II (USA) (SLUS_006.62).".into()));
    }

    #[test]
    fn a_chosen_second_disc_must_be_right() {
        assert!(playable([true, true], false, true));
        assert!(playable([true, false], true, false));
        assert!(!playable([true, false], true, true));
        assert!(!playable([true, false], false, false));
        assert!(!playable([false, true], false, false));
    }

    #[test]
    fn notes_explain_the_pair() {
        let (us, pal, fr) = (Region::Usa, Region::PalEn, Region::PalFr);
        let note = |one, two| note([one, two], Lang::En);
        assert_eq!(note(None, None), None);
        assert_eq!(note(Some((us, 0)), None), None);
        assert_eq!(note(Some((us, 0)), Some((us, 1))), None);
        assert_eq!(note(Some((us, 1)), Some((us, 0))).unwrap(), "Discs 1 and 2 are swapped.");
        assert_eq!(note(Some((us, 0)), Some((us, 0))).unwrap(), "Both images are disc 1.");
        assert!(note(Some((us, 0)), Some((pal, 1))).unwrap().contains("(USA, PAL English)"));
        assert!(note(Some((pal, 0)), Some((fr, 1))).unwrap().contains("(PAL English, PAL French)"));
        for region in [pal, fr, Region::Japan] {
            let text = note(Some((region, 0)), Some((region, 1))).unwrap();
            assert!(
                text.contains(region.label()) && text.contains("Choose US discs") && text.contains("Game language")
            );
            assert_eq!(note(Some((region, 0)), None).unwrap(), text);
        }
    }
}
