use audio_types::{AppId, BackendError, CaptureTarget, OutputId};

pub(crate) fn app(app: &AppId, error: BackendError) -> BackendError {
    match error {
        e @ (BackendError::Notice(_)
        | BackendError::App(..)
        | BackendError::Output(..)
        | BackendError::AppNotFound(_)
        | BackendError::OutputNotFound(_)) => e,
        e => BackendError::App(app.clone(), e.to_string()),
    }
}
pub(crate) fn output(output: &OutputId, error: BackendError) -> BackendError {
    match error {
        e @ (BackendError::Output(..) | BackendError::OutputNotFound(_)) => e,
        e => BackendError::Output(output.clone(), e.to_string()),
    }
}
pub(crate) fn capture(target: &CaptureTarget, error: BackendError) -> BackendError {
    match target {
        CaptureTarget::App(id) => app(id, error),
        _ => error,
    }
}
pub(crate) fn mixer(app_id: &AppId, error: BackendError) -> BackendError {
    match error {
        BackendError::AppNotFound(_) => BackendError::Notice(format!(
            "{} closed. Its local mixer will resume when it plays again.",
            app_id.0
        )),
        e => app(app_id, e),
    }
}

#[derive(Default)]
pub(crate) struct Transition(Option<BackendError>);
impl Transition {
    /// A persistent failure is delivered once; recovery permits a later new failure.
    pub fn update(&mut self, next: Option<BackendError>) -> Option<BackendError> {
        if self.0 == next {
            return None;
        }
        self.0 = next.clone();
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closed_mixer_is_one_notice_per_exit_and_faults_keep_their_owner() {
        let id = AppId("browser".into());
        let closed = mixer(&id, BackendError::AppNotFound(id.clone()));
        assert!(matches!(closed, BackendError::Notice(_)));
        let mut transition = Transition::default();
        assert_eq!(
            transition.update(Some(closed.clone())),
            Some(closed.clone())
        );
        for _ in 0..100 {
            assert_eq!(transition.update(Some(closed.clone())), None);
        }
        assert_eq!(transition.update(None), None);
        assert_eq!(transition.update(Some(closed.clone())), Some(closed));
        assert_eq!(
            app(&id, BackendError::Os("capture stopped".into())),
            BackendError::App(id.clone(), "capture stopped".into())
        );
        let out = OutputId("headphones".into());
        let failure = output(&out, BackendError::Os("disconnected".into()));
        assert_eq!(
            mixer(&id, failure.clone()),
            BackendError::Output(out, "disconnected".into())
        );
        assert_eq!(capture(&CaptureTarget::App(id), failure.clone()), failure);
    }
}
