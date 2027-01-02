//! Encoder selection for a recording session. Capability queries remain strict: a successful
//! software fallback does not mean a requested hardware encoder works.
use std::io;

pub(crate) type Detect = fn(&str) -> io::Result<(String, Vec<String>)>;

pub(crate) struct Selection {
    pub name: String,
    pub args: Vec<String>,
    /// Stable text for Diagnostics; do not include FFmpeg stderr, paths, or device identifiers.
    pub fallback: Option<String>,
}

impl Selection {
    pub fn start(mode: &str, detect: Detect) -> io::Result<Self> {
        match detect(mode) {
            Ok((name, args)) => Ok(Self {
                fallback: (mode == "Auto" && name == "Software").then(|| {
                    "Automatic: no eligible hardware encoder passed the startup probe".into()
                }),
                name,
                args,
            }),
            Err(error)
                if matches!(mode, "VAAPI" | "NVENC" | "AMF" | "QSV")
                    && error.kind() == io::ErrorKind::NotFound =>
            {
                Self::software(mode, "unavailable at startup", detect)
            }
            Err(error) => Err(error),
        }
    }

    fn software(from: &str, reason: &str, detect: Detect) -> io::Result<Self> {
        let (name, args) = detect("Software").map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("{from} {reason}; software fallback is unavailable: {error}"),
            )
        })?;
        Ok(Self {
            name,
            args,
            fallback: Some(format!("{from} {reason}")),
        })
    }

    /// Once the real encoder stops (even if its probe passed), try software once. Software
    /// failures stay with the recorder's bounded restart policy, never cycling back to hardware.
    pub fn after_failure(&mut self, reason: &'static str, detect: Detect) -> io::Result<bool> {
        if self.name == "Software" {
            return Ok(false);
        }
        *self = Self::software(&self.name, reason, detect)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn probe(name: &str) -> io::Result<(String, Vec<String>)> {
        match name {
            "Software" => Ok((name.into(), vec!["libx264".into()])),
            "Auto" | "NVENC" => Ok(("NVENC".into(), vec!["h264_nvenc".into()])),
            _ => Err(io::Error::from(io::ErrorKind::NotFound)),
        }
    }

    #[test]
    fn unavailable_named_hardware_falls_back_without_faking_capability() {
        for name in ["QSV", "AMF", "VAAPI"] {
            assert!(probe(name).is_err());
            let selected = Selection::start(name, probe).unwrap();
            assert_eq!(selected.name, "Software");
            assert_eq!(selected.args, ["libx264"]);
            assert_eq!(
                selected.fallback.unwrap(),
                format!("{name} unavailable at startup")
            );
        }
        assert!(Selection::start("unknown", probe).is_err());
    }

    #[test]
    fn a_real_failure_switches_both_auto_and_named_hardware_only_once() {
        for mode in ["Auto", "NVENC"] {
            let mut selected = Selection::start(mode, probe).unwrap();
            assert_eq!(selected.name, "NVENC");
            assert!(selected.fallback.is_none());
            assert!(
                selected
                    .after_failure("stopped taking frames", probe)
                    .unwrap()
            );
            assert_eq!(selected.name, "Software");
            assert_eq!(selected.args, ["libx264"]);
            assert_eq!(
                selected.fallback.as_deref(),
                Some("NVENC stopped taking frames")
            );
            // No second probe, even if software fails.
            assert!(
                !selected
                    .after_failure("stopped taking frames", |_| panic!("retried"))
                    .unwrap()
            );
        }
    }

    #[test]
    fn automatic_explains_software_but_an_explicit_software_choice_is_not_a_fallback() {
        let software: Detect = |_| Ok(("Software".into(), vec!["libx264".into()]));
        assert!(
            Selection::start("Auto", software)
                .unwrap()
                .fallback
                .unwrap()
                .contains("startup probe")
        );
        assert!(
            Selection::start("Software", software)
                .unwrap()
                .fallback
                .is_none()
        );
    }

    #[test]
    fn no_working_encoder_is_not_reported_as_a_successful_switch() {
        fn unavailable(_: &str) -> io::Result<(String, Vec<String>)> {
            Err(io::Error::from(io::ErrorKind::NotFound))
        }
        assert!(Selection::start("QSV", unavailable).is_err());
        let mut selected = Selection::start("NVENC", probe).unwrap();
        let err = selected
            .after_failure("failed to start", unavailable)
            .unwrap_err();
        assert!(err.to_string().contains("software fallback is unavailable"));
        assert_eq!(selected.name, "NVENC");
        assert!(selected.fallback.is_none());
    }
}
