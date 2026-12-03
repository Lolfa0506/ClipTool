//! Whether Windows lets ClipTool use the microphone.
//!
//! The Store version has a switch of its own under Settings > Privacy & security > Microphone. Until the
//! user has answered Windows' question it says "Prompt", and a microphone opened from a background thread
//! then fails (0x8007041D: Windows cannot show its question there). Windows asks only when the microphone
//! is opened from the thread with the windows: see `proc_audio::ask_for_mic`.

use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use winreg::RegKey;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    Allowed,
    /// Switched off in the Windows privacy settings: only the user can switch it on there.
    Denied,
    /// Store version: Windows has not asked the user yet.
    Ask,
}

impl Access {
    /// For the page: "allowed", "denied" or "ask".
    pub fn name(self) -> &'static str {
        match self {
            Access::Allowed => "allowed",
            Access::Denied => "denied",
            Access::Ask => "ask",
        }
    }
}

const STORE: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore";
/// Group policies "Let Windows apps access ...".
const POLICY: &str = r"Software\Policies\Microsoft\Windows\AppPrivacy";

/// What the Windows privacy settings say right now. CLIPTOOL_FAKE_MIC=allowed|denied|ask pretends it (tests).
pub fn access() -> Access {
    read("microphone", "LetAppsAccessMicrophone", "CLIPTOOL_FAKE_MIC")
}

/// The same for any of the things Windows asks about (`capability`, as the settings store it), with its group
/// policy `policy_value`. The environment variable `fake` pretends an answer in tests; "file:<path>" takes it
/// from that file each time (a test that changes the answer while the app runs).
pub fn read(capability: &str, policy_value: &str, fake: &str) -> Access {
    let pretended = crate::util::test_env(fake).map(|v| match v.strip_prefix("file:") {
        Some(path) => std::fs::read_to_string(path).unwrap_or_default().trim().to_string(),
        None => v,
    });
    match pretended.as_deref() {
        Some("allowed") => return Access::Allowed,
        Some("denied") => return Access::Denied,
        Some("ask") => return Access::Ask,
        _ => {}
    }
    let value = |root, path: &str| {
        RegKey::predef(root).open_subkey(path).and_then(|k| k.get_value::<String, _>("Value")).ok()
    };
    let family = crate::util::package_family_name();
    let key = format!(r"{STORE}\{capability}");
    let own = format!(r"{key}\{}", family.as_deref().unwrap_or("NonPackaged"));
    // The policy is for Windows apps (packaged) only.
    let forced = family.as_deref().and_then(|f| {
        let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(POLICY).ok()?;
        let list = |name: &str| key.get_value::<Vec<String>, _>(format!("{policy_value}_{name}")).unwrap_or_default();
        policy(
            key.get_value::<u32, _>(policy_value).ok(),
            &list("ForceAllowTheseApps"),
            &list("ForceDenyTheseApps"),
            &list("UserInControlOfTheseApps"),
            f,
        )
    });
    decide(
        value(HKEY_LOCAL_MACHINE, &key).as_deref(),
        value(HKEY_CURRENT_USER, &key).as_deref(),
        value(HKEY_CURRENT_USER, &own).as_deref(),
        family.is_some(),
        forced,
    )
}

/// What the group policy says for the app with the package family name `family`: Some(true) always allowed,
/// Some(false) always denied, None up to the user. The lists name single apps and come before `default`
/// (1 force allow, 2 force deny, 0 user in control).
fn policy(default: Option<u32>, allow: &[String], deny: &[String], user: &[String], family: &str) -> Option<bool> {
    let has = |l: &[String]| l.iter().any(|x| x.trim().eq_ignore_ascii_case(family));
    if has(deny) {
        Some(false)
    } else if has(allow) {
        Some(true)
    } else if has(user) {
        None
    } else {
        match default {
            Some(1) => Some(true),
            Some(2) => Some(false),
            _ => None,
        }
    }
}

/// `machine`: the switch for the whole PC. `user`: "Microphone access" of this user (counts for the Store
/// version). `own`: the Store version's own switch ("Allow", "Deny" or "Prompt"), or for the normal version
/// "Let desktop apps access your microphone". `forced`: the group policy (Store version only), above all of them.
fn decide(machine: Option<&str>, user: Option<&str>, own: Option<&str>, packaged: bool, forced: Option<bool>) -> Access {
    let is = |v: Option<&str>, want: &str| v.is_some_and(|v| v.eq_ignore_ascii_case(want));
    if let (true, Some(on)) = (packaged, forced) {
        return if on { Access::Allowed } else { Access::Denied };
    }
    if is(machine, "Deny") || (packaged && is(user, "Deny")) || is(own, "Deny") {
        Access::Denied
    } else if packaged && !is(own, "Allow") {
        Access::Ask // "Prompt", or Windows has no entry for it yet
    } else {
        Access::Allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_switches_mean() {
        use Access::*;
        // Store version.
        assert_eq!(decide(Some("Allow"), Some("Allow"), Some("Allow"), true, None), Allowed);
        assert_eq!(decide(Some("Allow"), Some("Allow"), Some("Prompt"), true, None), Ask, "the case of 2026-12-02");
        assert_eq!(decide(None, None, None, true, None), Ask, "no entry yet");
        assert_eq!(decide(Some("Allow"), Some("Allow"), Some("Deny"), true, None), Denied);
        assert_eq!(decide(Some("Allow"), Some("Deny"), Some("Allow"), true, None), Denied, "microphone access off for the user");
        assert_eq!(decide(Some("Deny"), Some("Allow"), Some("Allow"), true, None), Denied, "off for the whole PC");
        assert_eq!(decide(Some("Deny"), Some("Allow"), Some("Prompt"), true, None), Denied, "asking would not help");
        assert_eq!(decide(None, None, Some("allow"), true, None), Allowed, "case does not matter");
        // Normal version: no question of its own, only the switch for desktop apps.
        assert_eq!(decide(Some("Allow"), Some("Allow"), Some("Allow"), false, None), Allowed);
        assert_eq!(decide(None, None, None, false, None), Allowed);
        assert_eq!(decide(Some("Allow"), Some("Deny"), None, false, None), Allowed, "the switch for Store apps only");
        assert_eq!(decide(Some("Allow"), Some("Allow"), Some("Deny"), false, None), Denied);
        assert_eq!(decide(Some("Deny"), None, None, false, None), Denied);
        // Group policy, for the Store version only.
        assert_eq!(decide(Some("Allow"), Some("Allow"), Some("Prompt"), true, Some(true)), Allowed, "forced on");
        assert_eq!(decide(Some("Allow"), Some("Allow"), Some("Allow"), true, Some(false)), Denied, "forced off");
        assert_eq!(decide(Some("Allow"), Some("Allow"), Some("Deny"), false, Some(true)), Denied, "not for desktop apps");
    }

    #[test]
    fn what_the_policy_means() {
        let me = "Lolfa.ClipTool_7rxp95mpb231c";
        let l = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(policy(None, &[], &[], &[], me), None, "no policy");
        assert_eq!(policy(Some(0), &[], &[], &[], me), None);
        assert_eq!(policy(Some(1), &[], &[], &[], me), Some(true));
        assert_eq!(policy(Some(2), &[], &[], &[], me), Some(false));
        assert_eq!(policy(Some(2), &l(&["lolfa.cliptool_7rxp95mpb231c"]), &[], &[], me), Some(true), "named apps first");
        assert_eq!(policy(Some(1), &[], &l(&["Other_x", me]), &[], me), Some(false));
        assert_eq!(policy(Some(1), &[], &[], &l(&[me]), me), None);
        assert_eq!(policy(None, &l(&["Other_x"]), &[], &[], me), None, "other apps do not count");
    }
}
