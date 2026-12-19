use crate::models::Voice;
use anyhow::{Result, bail};

fn voice(id: &str, name: &str, engine: &str, gender: &str, locale: &str, speaker: i32) -> Voice {
    Voice {
        id: id.into(),
        name: name.into(),
        engine: engine.into(),
        gender: gender.into(),
        locale: locale.into(),
        speaker,
    }
}

pub fn local() -> Vec<Voice> {
    // Speaker order is the official kokoro-multi-lang-v1_0 voices.bin table.
    const KOKORO: &[&str] = &[
        "af_alloy",
        "af_aoede",
        "af_bella",
        "af_heart",
        "af_jessica",
        "af_kore",
        "af_nicole",
        "af_nova",
        "af_river",
        "af_sarah",
        "af_sky",
        "am_adam",
        "am_echo",
        "am_eric",
        "am_fenrir",
        "am_liam",
        "am_michael",
        "am_onyx",
        "am_puck",
        "am_santa",
        "bf_alice",
        "bf_emma",
        "bf_isabella",
        "bf_lily",
        "bm_daniel",
        "bm_fable",
        "bm_george",
        "bm_lewis",
        "ef_dora",
        "em_alex",
        "ff_siwis",
        "hf_alpha",
        "hf_beta",
        "hm_omega",
        "hm_psi",
        "if_sara",
        "im_nicola",
        "jf_alpha",
        "jf_gongitsune",
        "jf_nezumi",
        "jf_tebukuro",
        "jm_kumo",
        "pf_dora",
        "pm_alex",
        "pm_santa",
        "zf_xiaobei",
        "zf_xiaoni",
        "zf_xiaoxiao",
        "zf_xiaoyi",
        "zm_yunjian",
        "zm_yunxi",
        "zm_yunxia",
        "zm_yunyang",
        "em_santa",
    ];
    KOKORO
        .iter()
        .enumerate()
        .map(|(speaker, id)| {
            let locale = match id.as_bytes()[0] {
                b'a' => "en-US",
                b'b' => "en-GB",
                b'e' => "es-ES",
                b'f' => "fr-FR",
                b'h' => "hi-IN",
                b'i' => "it-IT",
                b'j' => "ja-JP",
                b'p' => "pt-BR",
                b'z' => "zh-CN",
                _ => unreachable!(),
            };
            let name = &id[3..];
            let name = format!("{}{}", name[..1].to_uppercase(), &name[1..]);
            voice(
                id,
                &format!("Kokoro - {name}"),
                "kokoro",
                if id.as_bytes()[1] == b'f' {
                    "Female"
                } else {
                    "Male"
                },
                locale,
                speaker as i32,
            )
        })
        .chain(
            // FP32 bundles from the official sherpa-onnx tts-models release.
            include_str!("piper-models.txt").lines().map(|id| {
                let (locale, model) = id.split_once('-').unwrap();
                let (name, quality) = ["x_low", "low", "medium", "high"]
                    .into_iter()
                    .find_map(|quality| {
                        model
                            .strip_suffix(&format!("-{quality}"))
                            .or_else(|| model.strip_suffix(&format!("_{quality}")))
                            .map(|name| (name, quality))
                    })
                    .unwrap_or((model, "standard"));
                let gender = match name {
                    "lessac"
                    | "amy"
                    | "alba"
                    | "cori"
                    | "jenny_dioco"
                    | "kathleen"
                    | "kristin"
                    | "ljspeech"
                    | "hfc_female"
                    | "southern_english_female" => "Female",
                    "ryan"
                    | "danny"
                    | "alan"
                    | "joe"
                    | "john"
                    | "hfc_male"
                    | "northern_english_male"
                    | "southern_english_male" => "Male",
                    _ => "Unspecified",
                };
                voice(
                    id,
                    &format!(
                        "Piper - {} ({})",
                        name.replace('_', " "),
                        quality.replace('_', " ")
                    ),
                    "piper",
                    gender,
                    &locale.replace('_', "-"),
                    0,
                )
            }),
        )
        .collect()
}

pub fn fallback() -> Vec<Voice> {
    [
        ("en-US-JennyNeural", "Jenny", "Female", "en-US"),
        ("en-US-GuyNeural", "Guy", "Male", "en-US"),
        ("en-US-AriaNeural", "Aria", "Female", "en-US"),
        ("en-GB-SoniaNeural", "Sonia", "Female", "en-GB"),
        ("en-GB-RyanNeural", "Ryan", "Male", "en-GB"),
    ]
    .into_iter()
    .map(|(id, name, gender, locale)| {
        voice(id, &format!("Microsoft {name}"), "cloud", gender, locale, 0)
    })
    .collect()
}

pub fn resolve(engine: &str, id: &str) -> Voice {
    local()
        .into_iter()
        .chain(fallback())
        .find(|v| v.engine == engine && v.id == id)
        .unwrap_or_else(|| {
            let mut parts = id.splitn(3, '-');
            let language = parts.next().unwrap_or("");
            let region = parts.next().unwrap_or("");
            let name = parts.next().unwrap_or("");
            let locale = if engine == "cloud"
                && (2..=3).contains(&language.len())
                && language.bytes().all(|c| c.is_ascii_lowercase())
                && (region.len() == 2 && region.bytes().all(|c| c.is_ascii_uppercase())
                    || region.len() == 3 && region.bytes().all(|c| c.is_ascii_digit()))
                && name.len() > "Neural".len()
                && name.ends_with("Neural")
                && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            {
                &id[..language.len() + 1 + region.len()]
            } else {
                ""
            };
            voice(id, id, engine, "", locale, 0)
        })
}

/// Local IDs are an allowlist, not filesystem paths supplied by the UI.
pub fn bundle(voice: &Voice) -> Result<String> {
    if !local()
        .iter()
        .any(|v| v.engine == voice.engine && v.id == voice.id)
    {
        bail!("Unknown local voice: {} / {}", voice.engine, voice.id);
    }

    Ok(if voice.engine == "kokoro" {
        "kokoro-multi-lang-v1_0".into()
    } else {
        format!("vits-piper-{}", voice.id)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_cloud_voices_retain_explicit_language_before_catalog_loads() {
        assert_eq!(resolve("cloud", "en-US-BrianNeural").locale, "en-US");
        assert_eq!(resolve("cloud", "en-GB-ThomasNeural").locale, "en-GB");
        assert_eq!(resolve("cloud", "ar-SA-HamedNeural").locale, "ar-SA");
        assert_eq!(resolve("cloud", "es-419-SamuelNeural").locale, "es-419");
    }

    #[test]
    fn unknown_voice_languages_are_not_assumed_to_be_english() {
        for id in [
            "Brian",
            "unknown",
            "en-US",
            "en-US-Neural",
            "en-us-BrianNeural",
        ] {
            assert!(resolve("cloud", id).locale.is_empty(), "{id}");
        }
        assert!(resolve("unknown", "en-US-BrianNeural").locale.is_empty());
        assert_eq!(resolve("kokoro", "af_bella").locale, "en-US");
    }

    #[test]
    fn expanded_catalog_preserves_speaker_mapping_and_separate_piper_qualities() {
        assert_eq!(resolve("kokoro", "af_bella").speaker, 2);
        assert_eq!(resolve("kokoro", "bm_lewis").speaker, 27);
        assert_eq!(resolve("kokoro", "em_santa").speaker, 53);
        assert_eq!(resolve("kokoro", "zf_xiaobei").locale, "zh-CN");
        let local = local();
        let mut keys = std::collections::HashSet::new();
        for voice in &local {
            assert!(keys.insert((&voice.engine, &voice.id)));
            assert!(bundle(voice).is_ok());
        }
        for quality in ["low", "medium", "high"] {
            let voice = resolve("piper", &format!("en_US-lessac-{quality}"));
            assert!(voice.name.contains(quality));
            assert_eq!(bundle(&voice).unwrap(), format!("vits-piper-{}", voice.id));
        }
        assert!(bundle(&resolve("piper", "../../untrusted")).is_err());
    }
}
