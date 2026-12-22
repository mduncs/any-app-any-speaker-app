//! Device inputs are sessions, not saved app preferences. Only the source's
//! local Send action may open one; reconcile can stop it but never start it.
use crate::{
    App, ControlError, ControlResult, Controller, Machine, Output, Problem, Profile, Route, State,
    Stats,
};
use audio_types::{InputId, InputInfo};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub fn is_input(id: &str) -> bool {
    id.starts_with("input:")
}

pub fn is_input_feed(id: &str) -> bool {
    id.starts_with("input-feed:")
}

/// An authenticated consumer can invite one computer, never start its mic.
/// Keep this out of app destinations, default selection and durable settings.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct InputFeed {
    pub source_machine_id: String,
    #[serde(flatten)]
    pub output: Output,
}

impl State {
    pub(crate) fn input_feed(&self, source: &str, receiver: &str, id: &str) -> Option<&Output> {
        self.input_feeds
            .iter()
            .find(|f| {
                f.source_machine_id == source
                    && f.output.machine_id == receiver
                    && f.output.id == id
            })
            .map(|f| &f.output)
    }
}

/// Route.app_id already scopes a stream by source machine. Reserve a disjoint
/// namespace for inputs and keep serial numbers / native endpoint paths local.
pub fn input_source_id(id: &InputId) -> String {
    format!("input:{:x}", Sha256::digest(id.0.as_bytes()))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Input {
    pub machine_id: String,
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub sample_rate: u32,
    pub channels: u16,
}

impl Input {
    pub(crate) fn device(machine_id: &str, info: InputInfo) -> Self {
        Self {
            machine_id: machine_id.into(),
            id: input_source_id(&info.id),
            name: info.display_name,
            is_default: info.is_default,
            sample_rate: info.sample_rate,
            channels: info.channels,
        }
    }
    // Only the media adapter needs an app-shaped source for its existing
    // route/packet engine. This never enters the app list or the OS mixer.
    fn source(&self, profile: Profile) -> App {
        App {
            icon_id: None,
            plays_home: false,
            machine_id: self.machine_id.clone(),
            id: self.id.clone(),
            name: self.name.clone(),
            category: "input".into(),
            profile,
            volume: 1.,
            muted: false,
            private: false,
            is_playing: true,
            temporary: false,
            level_left: 0.,
            level_right: 0.,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub(crate) enum InputRequest {
    Send {
        machine_id: String,
        input_id: String,
        destination_machine_id: String,
        output_id: String,
        profile: Option<Profile>,
    },
    Stop {
        machine_id: String,
        input_id: String,
    },
}

impl Controller {
    pub(crate) fn input_peer(&self, peer: &str) -> ControlResult<&Machine> {
        let own = &self.state.this_machine_id;
        if !self.state.settings.enabled || self.state.sleeping.contains(own) {
            return Err(ControlError::invalid(
                "Turn on sharing before sending an input.",
            ));
        }
        if peer == own {
            return Err(ControlError::invalid(
                "Choose another computer. Playing this input here could cause feedback.",
            ));
        }
        let nearby = crate::nearby::is_peer(peer)
            && self.engine.nearby().is_some_and(|link| link.paired(peer));
        if (!nearby && self.engine.runtime_problem().is_some())
            || !self
                .state
                .machines
                .iter()
                .any(|m| m.is_self && (nearby || m.online) && !m.console_locked)
        {
            return Err(ControlError::invalid(
                "Unlock this computer and check its audio connection.",
            ));
        }
        let destination = self
            .state
            .machines
            .iter()
            .find(|m| {
                m.id == peer
                    && !m.is_self
                    && m.connected
                    && m.online
                    && m.enabled
                    && !m.console_locked
                    && m.media_available != Some(false)
                    && !self.state.sleeping.contains(&m.id)
            })
            .ok_or_else(|| {
                ControlError::invalid(
                    "Connect and unlock the other computer and turn on sharing there.",
                )
            })?;
        if !self.state.input_receivers.contains(peer) {
            return Err(ControlError::invalid(
                "Update the other computer before sending it an input.",
            ));
        }
        Ok(destination)
    }
    fn input_destination(&self, input: &str, peer: &str, output: &str) -> ControlResult<&Machine> {
        let own = &self.state.this_machine_id;
        let destination = self.input_peer(peer)?;
        if !self
            .state
            .inputs
            .iter()
            .any(|i| i.machine_id == *own && i.id == input)
        {
            return Err(ControlError::missing(
                "The selected input is no longer connected.",
            ));
        }
        if is_input_feed(output) {
            if self.state.input_feed(own, peer, output).is_none()
                || self.state.routes.iter().any(|r| {
                    r.output_id == output && r.destination_machine_id == peer && r.app_id != input
                })
            {
                return Err(ControlError::invalid(
                    "Connect an available audio reader on the other computer.",
                ));
            }
        } else if output.is_empty()
            || !self
                .state
                .outputs
                .iter()
                .any(|o| o.machine_id == peer && o.id == output)
        {
            return Err(ControlError::missing(
                "Choose a connected output on the other computer.",
            ));
        }
        if self.state.routes.iter().any(|r| {
            is_input(&r.app_id)
                && r.state == "active"
                && r.source_machine_id == peer
                && r.destination_machine_id == *own
        }) {
            return Err(ControlError::invalid(
                "Stop the input coming back from this computer first to avoid feedback.",
            ));
        }
        Ok(destination)
    }

    pub(crate) fn change_input(&mut self, request: InputRequest) -> ControlResult<()> {
        let own = self.state.this_machine_id.clone();
        let (machine, id) = match &request {
            InputRequest::Send {
                machine_id,
                input_id,
                ..
            }
            | InputRequest::Stop {
                machine_id,
                input_id,
            } => (machine_id, input_id),
        };
        if machine != &own || !is_input(id) {
            return Err(ControlError::invalid("Choose an input on this computer."));
        }
        let existing = self
            .state
            .routes
            .iter()
            .find(|r| r.source_machine_id == own && r.app_id == *id)
            .cloned();
        let InputRequest::Send {
            input_id,
            destination_machine_id,
            output_id,
            profile,
            ..
        } = request
        else {
            if let Some(route) = existing {
                self.engine.stop(&route).map_err(ControlError::engine)?;
                self.state.routes.retain(|r| r.id != route.id);
            }
            self.state.problems.retain(|p| p.code != "input_stopped");
            return Ok(());
        };
        if existing.is_some() {
            return Err(ControlError::invalid(
                "Stop sending this input before choosing another destination.",
            ));
        }
        let destination = self
            .input_destination(&input_id, &destination_machine_id, &output_id)?
            .clone();
        let input = self
            .state
            .inputs
            .iter()
            .find(|i| i.machine_id == own && i.id == input_id)
            .unwrap();
        let profile = profile.unwrap_or(Profile::Live);
        let source = input.source(profile);
        let route = Route {
            id: crate::storage::random_hex().map_err(ControlError::engine)?,
            source_machine_id: own,
            app_id: input_id,
            destination_machine_id: destination_machine_id.clone(),
            output_id: output_id.clone(),
            profile,
            follow_default_output: false,
            home_output_id: None,
            home_follows_default: false,
            process_generation: None,
            state: "active".into(),
            retry_after_ms: None,
            effective_machine_id: destination_machine_id,
            effective_output_id: output_id,
            stats: Stats::default(),
            problems: vec![],
        };
        let started = self
            .engine
            .sync_app(&source, &[(route.clone(), destination)])
            .into_iter()
            .find(|(id, _)| *id == route.id)
            .map_or_else(
                || Err("The audio input did not start.".into()),
                |(_, result)| result,
            );
        if let Err(error) = started {
            let _ = self.engine.stop(&route);
            return Err(ControlError::engine(error));
        }
        self.state.problems.retain(|p| p.code != "input_stopped");
        self.state.routes.push(route);
        Ok(())
    }

    pub(crate) fn supervise_inputs(&mut self) {
        // Capabilities, feed invitations and incoming input names belong to
        // one authenticated connection, not to a remembered machine.
        let own = &self.state.this_machine_id;
        self.state.input_receivers.retain(|id| {
            id == own
                || self
                    .state
                    .machines
                    .iter()
                    .any(|m| m.id == *id && m.online && m.connected)
        });
        let peers = &self.state.input_receivers;
        self.state.inputs.retain(|i| peers.contains(&i.machine_id));
        self.state
            .input_feeds
            .retain(|f| peers.contains(&f.output.machine_id));
        if !self.state.input_feeds.is_empty() {
            let expired = self.state.input_feeds.iter().any(|feed| {
                feed.output.machine_id == *own
                    && (self.input_peer(&feed.source_machine_id).is_err()
                        || !self.backend.input_feed_live(&feed.output.id))
            });
            if expired {
                self.state
                    .input_feeds
                    .retain(|f| f.output.machine_id != *own);
            }
        }
        let ended: Vec<_> = self
            .state
            .routes
            .iter()
            .filter(|r| is_input(&r.app_id))
            .filter(|r| {
                if r.source_machine_id != *own {
                    return !self.state.input_receivers.contains(&r.source_machine_id);
                }
                r.state != "active"
                    || !self.engine.media_healthy(r)
                    || self
                        .input_destination(&r.app_id, &r.destination_machine_id, &r.output_id)
                        .is_err()
            })
            .cloned()
            .collect();
        for route in ended {
            let _ = self.engine.stop(&route);
            self.state.routes.retain(|r| r.id != route.id);
            if self.state.settings.enabled && route.source_machine_id == *own {
                self.state.problems.push(Problem::new(
                    "input_stopped",
                    "Input sharing stopped. Check both devices and choose Send to start again.",
                    None,
                    Some(self.state.this_machine_id.clone()),
                ));
            }
        }
    }
}
