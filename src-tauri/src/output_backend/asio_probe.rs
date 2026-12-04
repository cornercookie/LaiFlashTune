use crate::output_control::valid_name;

pub(crate) fn unique_name(names: &[String], name: &str) -> bool {
    valid_name(name, 512)
        && names
            .iter()
            .filter(|n| n.eq_ignore_ascii_case(name))
            .take(2)
            .count()
            == 1
        && names.iter().any(|n| n == name)
}

pub(crate) fn probe_installed(
    names: &[String],
    mut inspect: impl FnMut(&str) -> (bool, bool),
) -> Result<Vec<String>, ()> {
    let mut checked = Vec::new();
    for name in names.iter().filter(|name| unique_name(names, name)) {
        let (supported, released) = inspect(name);
        if !released {
            return Err(());
        }
        if supported {
            checked.push(name.clone());
        }
    }
    Ok(checked)
}

#[derive(Default)]
pub(crate) struct ProbeRequest {
    deferred: bool,
}

impl ProbeRequest {
    pub(crate) fn ask(&mut self, holding: bool) -> bool {
        self.deferred = holding;
        !holding
    }

    pub(crate) fn ready(&self, holding: bool) -> bool {
        self.deferred && !holding
    }
}

#[cfg(test)]
#[test]
fn sec2_driver_probes_load_only_unique_targets_and_wait_for_release() {
    let names = ["指定", "其他", "other", "Other", "bad\n"].map(str::to_owned);
    let mut request = ProbeRequest::default();
    let mut calls = Vec::new();
    assert!(!request.ready(false));
    assert!(calls.is_empty());
    if unique_name(&names, "指定") {
        calls.push("指定".to_owned());
    }
    assert_eq!(calls, ["指定"]);
    assert!(!request.ask(true));
    assert!(!request.ask(true));
    assert!(!request.ready(true));
    assert_eq!(calls.len(), 1);
    assert!(request.ready(false));
    assert!(request.ask(false));
    let verified = probe_installed(&names, |name| {
        calls.push(name.to_owned());
        (name == "指定", true)
    })
    .unwrap();
    assert_eq!(calls, ["指定", "指定", "其他"]);
    assert_eq!(verified, ["指定"]);
    assert!(!request.ready(false));
    let mut attempts = 0;
    assert!(probe_installed(&names, |_| {
        attempts += 1;
        (true, false)
    })
    .is_err());
    assert_eq!(attempts, 1);
}
