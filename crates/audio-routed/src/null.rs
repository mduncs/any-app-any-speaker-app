//! Silent inventory fixture until the lead wires the independently built
//! backend-null crate. This adapter never opens a capture or output stream.
use route_control::audio_types_for_adapter::*;
pub struct NullInventory;
impl Backend for NullInventory {
    fn list_apps(&self) -> Result<Vec<AppInfo>, BackendError> {
        Ok([
            ("music", "Music"),
            ("browser", "Browser"),
            ("discord", "Discord"),
        ]
        .into_iter()
        .map(|(id, name)| AppInfo {
            id: AppId(id.into()),
            display_name: name.into(),
            pids: vec![],
            is_playing: true,
        })
        .collect())
    }
    fn list_outputs(&self) -> Result<Vec<OutputInfo>, BackendError> {
        Ok(vec![OutputInfo {
            id: OutputId("default".into()),
            display_name: "Silent test output".into(),
            is_default: true,
            is_virtual: true,
            sample_rate: 48_000,
            channels: 2,
        }])
    }
    fn capture_permission(&self) -> Permission {
        Permission::NotNeeded
    }
    fn capture(
        &self,
        _: &CaptureTarget,
        _: &CaptureOptions,
    ) -> Result<Box<dyn CaptureStream>, BackendError> {
        Err(BackendError::Os(
            "The inventory fixture does not capture audio.".into(),
        ))
    }
    fn open_output(
        &self,
        _: &OutputId,
        _: Format,
        _: Audibility,
    ) -> Result<Box<dyn RenderStream>, BackendError> {
        Err(BackendError::Os(
            "The inventory fixture does not open outputs.".into(),
        ))
    }
    fn set_app_muted(&self, _: &AppId, _: bool) -> Result<(), BackendError> {
        Ok(())
    }
    fn set_app_volume(&self, _: &AppId, _: f32) -> Result<(), BackendError> {
        Ok(())
    }
    fn subscribe(&self, _: Box<dyn Fn(BackendEvent) + Send + Sync>) {}
}
