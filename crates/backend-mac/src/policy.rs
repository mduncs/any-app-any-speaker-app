use audio_types::{AppId, AppInfo, BackendError, CaptureTarget};
use std::{collections::BTreeMap, path::PathBuf, time::Duration};

pub(crate) const MEMBERSHIP_REFRESH: Duration = Duration::from_millis(20);
pub(crate) const TAP_UID_PREFIX: &str = "any-app-any-speaker.tap.";

pub(crate) fn internal_device(uid: &str) -> bool {
    uid.starts_with(TAP_UID_PREFIX)
}

pub(crate) fn with_exclusions(
    target: &CaptureTarget,
    exclude: &[AppId],
) -> Result<CaptureTarget, BackendError> {
    match target {
        CaptureTarget::App(app) if exclude.contains(app) => Err(BackendError::App(
            app.clone(),
            "This app is excluded from capture.".into(),
        )),
        CaptureTarget::App(_) => Ok(target.clone()),
        CaptureTarget::EverythingExcept(existing) => {
            let mut excluded = existing.clone();
            excluded.extend_from_slice(exclude);
            excluded.sort();
            excluded.dedup();
            Ok(CaptureTarget::EverythingExcept(excluded))
        }
    }
}

pub(crate) struct Process {
    pub object: u32,
    pub pid: u32,
    pub id: AppId,
    pub playing: bool,
    pub name: String,
    pub bundle: String,
    pub ambiguous: bool,
    pub app_path: Option<PathBuf>,
}
pub(crate) fn validate_mute_membership(
    _processes: &[Process],
    target: &CaptureTarget,
) -> Result<(), BackendError> {
    let CaptureTarget::App(app) = target else {
        return Err(BackendError::Os("Persistent mute requires one app.".into()));
    };
    if app.0.starts_with("pid:") || crate::identity::shared_helper(&app.0) {
        return Err(BackendError::Os(
            "Persistent mute requires one app with a stable bundle identity.".into(),
        ));
    }
    Ok(())
}

/// Only app-specific bundle IDs may acquire future processes without identity resolution.
/// Shared Firefox/Electron/WebKit helpers must join through refreshed process membership.
pub(crate) fn restore_bundles(processes: &[Process], target: &CaptureTarget) -> Vec<String> {
    let CaptureTarget::App(app) = target else {
        return Vec::new();
    };
    if app.0.starts_with("pid:") || crate::identity::shared_helper(&app.0) {
        return Vec::new();
    }
    let prefix = format!("{}.", app.0);
    let mut bundles = vec![app.0.clone()];
    bundles.extend(
        processes
            .iter()
            .filter(|p| {
                p.id == *app
                    && !p.ambiguous
                    && p.bundle.starts_with(&prefix)
                    && !crate::identity::shared_helper(&p.bundle)
            })
            .map(|p| p.bundle.clone()),
    );
    bundles.sort();
    bundles.dedup();
    bundles
}

#[derive(Default, PartialEq, Eq, Debug)]
pub(crate) struct Membership {
    pub processes: Vec<u32>,
    pub bundles: Vec<String>,
}
impl Membership {
    pub fn resolve(
        processes: &[Process],
        own: u32,
        own_pid: u32,
        target: &CaptureTarget,
        mute: bool,
    ) -> Result<Self, BackendError> {
        if mute {
            validate_mute_membership(processes, target)?;
        }
        let ids = match select_processes(processes, own, own_pid, target) {
            Ok((ids, _)) => ids,
            Err(BackendError::AppNotFound(_)) => Vec::new(),
            Err(e) => return Err(e),
        };
        Ok(Self {
            processes: ids,
            bundles: if mute {
                restore_bundles(processes, target)
            } else {
                Vec::new()
            },
        })
    }

    /// Cache only a successful HAL update so failed refreshes are retried.
    pub fn refresh(
        &mut self,
        next: Self,
        force: bool,
        apply: impl FnOnce(&Self) -> Result<(), BackendError>,
    ) -> Result<(), BackendError> {
        if *self != next || force {
            apply(&next)?;
            *self = next;
        }
        Ok(())
    }
}

/// Audio clients are noisy at idle. Keep all playing clients and non-System app bundles.
pub(crate) fn list_apps(processes: Vec<Process>, own_pid: u32) -> Vec<AppInfo> {
    let mut apps: BTreeMap<AppId, (AppInfo, bool)> = BTreeMap::new();
    for p in processes.into_iter().filter(|p| p.pid != own_pid) {
        let visible_bundle = p.app_path.as_ref().is_some_and(|path| {
            path.extension().is_some_and(|ext| ext == "app") && !path.starts_with("/System")
        });
        let (app, visible) = apps.entry(p.id.clone()).or_insert_with(|| {
            (
                AppInfo {
                    display_name: p.name,
                    id: p.id,
                    pids: Vec::new(),
                    is_playing: false,
                },
                false,
            )
        });
        app.pids.push(p.pid);
        app.is_playing |= p.playing;
        *visible |= visible_bundle;
    }
    apps.into_values()
        .filter_map(|(mut app, visible)| {
            app.pids.sort_unstable();
            app.pids.dedup();
            (app.is_playing || visible).then_some(app)
        })
        .collect()
}
pub(crate) fn select_processes(
    processes: &[Process],
    own: u32,
    own_pid: u32,
    target: &CaptureTarget,
) -> Result<(Vec<u32>, bool), BackendError> {
    match target {
        CaptureTarget::App(app) => {
            if processes
                .iter()
                .any(|p| p.pid == own_pid && &p.id == app && !app.0.starts_with("pid:"))
            {
                return Err(BackendError::Os(
                    "Our own app cannot be captured because that would create an audio loop."
                        .into(),
                ));
            }
            let ids: Vec<_> = processes
                .iter()
                .filter(|p| &p.id == app && p.pid != own_pid && p.object != own)
                .map(|p| p.object)
                .collect();
            if ids.is_empty() {
                Err(BackendError::AppNotFound(app.clone()))
            } else {
                Ok((ids, false))
            }
        }
        CaptureTarget::EverythingExcept(apps) => {
            // Positive membership fails closed: a new (possibly Private) process cannot
            // enter the tap before its app identity and policy have been resolved.
            let mut ids: Vec<_> = processes
                .iter()
                .filter(|p| {
                    p.pid != own_pid && p.object != own && !p.ambiguous && !apps.contains(&p.id)
                })
                .map(|p| p.object)
                .collect();
            ids.sort_unstable();
            ids.dedup();
            Ok((ids, false))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn internal_devices_are_hidden_by_uid_only() {
        assert!(internal_device("any-app-any-speaker.tap.123.4"));
        assert!(!internal_device("BlackHole2ch_UID"));
        assert!(!internal_device("any-app-any-speaker.headphones"));
    }

    #[test]
    fn source_only_daemon_excludes_its_pid_after_output_registers() {
        let target = CaptureTarget::EverythingExcept(Vec::new());
        let ps = [process(10, "music", "music")];
        assert_eq!(select_processes(&ps, 0, 42, &target).unwrap().0, vec![10]);
        let mut own = process(99, "daemon", "daemon");
        own.pid = 42;
        let ps = [process(10, "music", "music"), own];
        assert_eq!(
            Membership::resolve(&ps, 0, 42, &target, false)
                .unwrap()
                .processes,
            vec![10]
        );
        assert!(select_processes(&ps, 0, 42, &CaptureTarget::App(AppId("daemon".into()))).is_err());
    }
    #[test]
    fn capture_options_exclusions_apply_before_tap_creation_and_refresh() {
        let private = AppId("private.app".into());
        assert!(with_exclusions(&CaptureTarget::App(private.clone()), std::slice::from_ref(&private)).is_err());
        let target = with_exclusions(
            &CaptureTarget::EverythingExcept(vec![AppId("other".into())]),
            &[private],
        )
        .unwrap();
        let ps = [
            process(10, "private.app", "private.app"),
            process(11, "public.app", "public.app"),
        ];
        assert_eq!(select_processes(&ps, 1, 1, &target).unwrap().0, vec![11]);
        assert_eq!(
            Membership::resolve(&ps, 1, 1, &target, false)
                .unwrap()
                .processes,
            vec![11]
        );
    }

    fn process(object: u32, app: &str, bundle: &str) -> Process {
        Process {
            object,
            pid: object,
            id: AppId(app.into()),
            playing: true,
            name: app.into(),
            bundle: bundle.into(),
            ambiguous: false,
            app_path: Some(PathBuf::from("/Applications/Test.app")),
        }
    }

    #[test]
    fn nested_helpers_route_mute_and_refresh_for_chrome_firefox_and_electron() {
        for (app, helper, persists) in [
            ("com.google.Chrome", "com.google.Chrome.helper", true),
            (
                "org.mozilla.firefoxdeveloperedition",
                "org.mozilla.plugincontainer",
                false,
            ),
            ("com.foo.app", "com.github.Electron.helper", false),
        ] {
            let target = CaptureTarget::App(AppId(app.into()));
            let mut ps = vec![process(10, app, app)];
            let mut current = Membership::resolve(&ps, 1, 1, &target, true).unwrap();
            assert_eq!(current.processes, vec![10]);
            ps.push(process(11, app, helper));
            // This is the same resolver/refresh path used by ManagedInput, with a fake HAL sink.
            let next = Membership::resolve(&ps, 1, 1, &target, true).unwrap();
            let mut applied = false;
            current
                .refresh(next, false, |next| {
                    assert_eq!(next.processes, vec![10, 11]);
                    assert_eq!(next.bundles.contains(&helper.to_owned()), persists);
                    assert!(next.bundles.contains(&app.to_owned()));
                    applied = true;
                    Ok(())
                })
                .unwrap();
            assert!(applied);
            // A relaunched helper replaces its old HAL object at the next refresh.
            ps[1].object = 12;
            ps[1].pid = 12;
            let next = Membership::resolve(&ps, 1, 1, &target, true).unwrap();
            current
                .refresh(next, false, |next| {
                    assert_eq!(next.processes, vec![10, 12]);
                    Ok(())
                })
                .unwrap();
        }
        assert!(MEMBERSHIP_REFRESH <= Duration::from_millis(250));
        assert_eq!(MEMBERSHIP_REFRESH, Duration::from_millis(20));
    }

    #[test]
    fn failed_membership_update_is_retried_and_unchanged_success_is_skipped() {
        let target = CaptureTarget::App(AppId("app".into()));
        let ps = vec![process(10, "app", "app")];
        let mut current = Membership::default();
        let snapshot = || Membership::resolve(&ps, 1, 1, &target, true).unwrap();
        assert!(current
            .refresh(snapshot(), false, |_| Err(BackendError::Os(
                "HAL failed".into()
            )))
            .is_err());
        assert!(current.processes.is_empty());
        current.refresh(snapshot(), false, |_| Ok(())).unwrap();
        current
            .refresh(snapshot(), false, |_| panic!("unchanged membership"))
            .unwrap();
        let mut forced = false;
        current
            .refresh(snapshot(), true, |_| {
                forced = true;
                Ok(())
            })
            .unwrap();
        assert!(forced);
    }

    #[test]
    fn persistent_helpers_require_root_prefix_boundary_and_resolved_owner() {
        let app = "com.foo.app";
        let ps = vec![
            process(10, app, app),
            process(11, app, "com.foo.application.helper"),
            process(12, "another.app", "com.foo.app.helper"),
            process(13, app, "com.apple.WebKit.GPU"),
            process(14, app, "com.foo.app.helper"),
            process(15, app, "com.foo.app.helper"),
        ];
        assert_eq!(
            restore_bundles(&ps, &CaptureTarget::App(AppId(app.into()))),
            vec![app.to_owned(), "com.foo.app.helper".to_owned()]
        );
    }

    #[test]
    fn own_process_is_excluded_in_both_modes_and_stable_self_target_refused() {
        let ps = vec![process(10, "own", "own"), process(11, "other", "other")];
        assert_eq!(
            select_processes(&ps, 10, 10, &CaptureTarget::App(AppId("other".into())))
                .unwrap()
                .0,
            vec![11]
        );
        assert!(select_processes(&ps, 10, 10, &CaptureTarget::App(AppId("own".into()))).is_err());
        assert_eq!(
            select_processes(&ps, 10, 10, &CaptureTarget::EverythingExcept(vec![]))
                .unwrap()
                .0,
            vec![11]
        );
    }

    #[test]
    fn refreshed_allowlist_excludes_private_relaunch_and_unknown_webkit() {
        let private = AppId("private.app".into());
        let target = CaptureTarget::EverythingExcept(vec![private]);
        let mut ps = vec![
            process(10, "private.app", "private.app"),
            process(11, "public.app", "public.app"),
        ];
        let mut unknown = process(12, "pid:12", "com.apple.WebKit.GPU");
        unknown.ambiguous = true;
        unknown.app_path = None;
        ps.push(unknown);
        ps.push(process(13, "private.app", "com.apple.WebKit.GPU"));
        ps.push(process(14, "public.app", "com.apple.WebKit.GPU"));
        assert_eq!(
            select_processes(&ps, 1, 1, &target).unwrap().0,
            vec![11, 14]
        );
        ps[0].object = 20;
        ps[3].object = 23;
        assert_eq!(
            select_processes(&ps, 1, 1, &target).unwrap().0,
            vec![11, 14]
        );
        assert_eq!(
            select_processes(&ps, 1, 1, &CaptureTarget::App(AppId("public.app".into())))
                .unwrap()
                .0,
            vec![11, 14]
        );
        assert!(
            validate_mute_membership(&ps, &CaptureTarget::App(AppId("public.app".into()))).is_ok()
        );
        assert_eq!(
            restore_bundles(&ps, &CaptureTarget::App(AppId("public.app".into()))),
            vec!["public.app"]
        );
    }

    #[test]
    fn idle_noise_is_hidden_but_every_playing_client_is_listed() {
        for (name, bundle, path, visible_idle) in [
            ("systemstats", "", None, false),
            ("audiomxd", "com.apple.audiomxd", None, false),
            (
                "Siri",
                "com.apple.Siri",
                Some("/System/Library/CoreServices/Siri.app"),
                false,
            ),
            ("claude", "com.anthropic.claude-code", None, false),
            (
                "Amphetamine",
                "com.if.Amphetamine",
                Some("/Applications/Amphetamine.app"),
                true,
            ),
            (
                "Other system",
                "system.other",
                Some("/System/Applications/Other.app"),
                false,
            ),
            (
                "Other app",
                "other.app",
                Some("/Systematic/Other.app"),
                true,
            ),
        ] {
            for playing in [false, true] {
                let mut p = process(
                    10,
                    if bundle.is_empty() { "pid:10" } else { bundle },
                    bundle,
                );
                p.playing = playing;
                p.name = name.into();
                p.app_path = path.map(PathBuf::from);
                let apps = list_apps(vec![p], 1);
                assert_eq!(
                    !apps.is_empty(),
                    playing || visible_idle,
                    "{name}: playing={playing}"
                );
            }
        }
    }

    #[test]
    fn list_groups_idle_siblings_of_playing_clients_and_excludes_self() {
        let mut idle = process(10, "app", "app");
        idle.playing = false;
        idle.app_path = None;
        let mut playing = process(11, "app", "app.helper");
        playing.app_path = None;
        let apps = list_apps(vec![idle, playing, process(1, "self", "self")], 1);
        assert_eq!(apps.len(), 1);
        assert!(apps[0].is_playing);
        assert_eq!(apps[0].pids, vec![10, 11]);
    }
}
