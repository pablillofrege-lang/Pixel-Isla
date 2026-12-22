//! OBS Studio's WebSocket protocol (version 5): the login, the requests we
//! make, and the state the island shows (REC or LIVE, time, scene).
//! Pure: the socket lives in `pixel-shell`.

use serde_json::{Value, json};

use super::hash::{base64_encode, sha256};

pub const RPC_VERSION: u32 = 1;
/// Events: General (1) + Scenes (4) + Outputs (64).
pub const EVENT_SUBSCRIPTIONS: u32 = 1 | 4 | 64;

/// The proof of the password OBS asks for: Base64(SHA-256(Base64(SHA-256(password + salt)) + challenge)).
#[must_use]
pub fn authentication(password: &str, salt: &str, challenge: &str) -> String {
    let secret = base64_encode(&sha256(format!("{password}{salt}").as_bytes()));
    base64_encode(&sha256(format!("{secret}{challenge}").as_bytes()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    /// OBS's greeting; `Some((challenge, salt))` when it wants a password.
    Hello(Option<(String, String)>),
    Identified,
    Event {
        kind: String,
        data: Value,
    },
    Response {
        id: String,
        ok: bool,
        data: Value,
    },
    Other,
}

#[must_use]
pub fn parse(text: &str) -> Message {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return Message::Other;
    };
    let data = value.get("d").cloned().unwrap_or(Value::Null);
    match value.get("op").and_then(Value::as_u64) {
        Some(0) => {
            let auth = data.get("authentication").and_then(|auth| {
                Some((
                    auth.get("challenge")?.as_str()?.to_owned(),
                    auth.get("salt")?.as_str()?.to_owned(),
                ))
            });
            Message::Hello(auth)
        }
        Some(2) => Message::Identified,
        Some(5) => Message::Event {
            kind: data
                .get("eventType")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            data: data.get("eventData").cloned().unwrap_or(Value::Null),
        },
        Some(7) => Message::Response {
            id: data
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            ok: data
                .pointer("/requestStatus/result")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            data: data.get("responseData").cloned().unwrap_or(Value::Null),
        },
        _ => Message::Other,
    }
}

/// The answer to OBS's greeting.
#[must_use]
pub fn identify(challenge: Option<(&str, &str)>, password: &str) -> String {
    let mut data = json!({
        "rpcVersion": RPC_VERSION,
        "eventSubscriptions": EVENT_SUBSCRIPTIONS,
    });
    if let Some((challenge, salt)) = challenge {
        data["authentication"] = Value::String(authentication(password, salt, challenge));
    }
    json!({ "op": 1, "d": data }).to_string()
}

#[must_use]
pub fn request(kind: &str, id: &str) -> String {
    json!({ "op": 6, "d": { "requestType": kind, "requestId": id } }).to_string()
}

/// What OBS says about itself, as the island shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObsState {
    pub streaming: bool,
    pub recording: bool,
    pub paused: bool,
    pub scene: String,
    /// How long the output had been running when we learned it, and when that was.
    stream_base: Option<(u64, u64)>,
    record_base: Option<(u64, u64)>,
}

/// What the pill says: `LIVE` or `REC`, the time and the scene.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    pub live: bool,
    pub paused: bool,
    pub time: String,
    pub scene: String,
}

impl ObsState {
    fn duration(data: &Value) -> Option<u64> {
        data.get("outputDuration").and_then(Value::as_u64)
    }

    /// The status requests we make after logging in.
    pub fn apply_response(&mut self, request_kind: &str, data: &Value, now_ms: u64) {
        match request_kind {
            "GetStreamStatus" => {
                self.streaming = data
                    .get("outputActive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.stream_base = self
                    .streaming
                    .then(|| (Self::duration(data).unwrap_or(0), now_ms));
            }
            "GetRecordStatus" => {
                self.recording = data
                    .get("outputActive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.paused = data
                    .get("outputPaused")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.record_base = self
                    .recording
                    .then(|| (Self::duration(data).unwrap_or(0), now_ms));
            }
            "GetCurrentProgramScene" => {
                if let Some(name) = data.get("currentProgramSceneName").and_then(Value::as_str) {
                    name.clone_into(&mut self.scene);
                }
            }
            _ => {}
        }
    }

    pub fn apply_event(&mut self, kind: &str, data: &Value, now_ms: u64) {
        let active = data.get("outputActive").and_then(Value::as_bool);
        match kind {
            "StreamStateChanged" => {
                if let Some(active) = active {
                    self.streaming = active;
                    self.stream_base = active.then_some((0, now_ms));
                }
            }
            "RecordStateChanged" => {
                if let Some(active) = active {
                    self.recording = active;
                    self.record_base = active.then_some((0, now_ms));
                    self.paused = false;
                }
                match data.get("outputState").and_then(Value::as_str) {
                    Some("OBS_WEBSOCKET_OUTPUT_PAUSED") => self.paused = true,
                    Some("OBS_WEBSOCKET_OUTPUT_RESUMED") => self.paused = false,
                    _ => {}
                }
            }
            "CurrentProgramSceneChanged" => {
                if let Some(name) = data.get("sceneName").and_then(Value::as_str) {
                    name.clone_into(&mut self.scene);
                }
            }
            "ExitStarted" => *self = Self::default(),
            _ => {}
        }
    }

    #[must_use]
    pub fn is_live_or_recording(&self) -> bool {
        self.streaming || self.recording
    }

    /// The pill's text: LIVE wins over REC.
    #[must_use]
    pub fn label(&self, now_ms: u64) -> Option<Label> {
        let (live, base) = if self.streaming {
            (true, self.stream_base)
        } else if self.recording {
            (false, self.record_base)
        } else {
            return None;
        };
        let elapsed_ms = base.map_or(0, |(at_start, learned)| {
            at_start + now_ms.saturating_sub(learned)
        });
        Some(Label {
            live,
            paused: !live && self.paused,
            time: format_elapsed(elapsed_ms / 1000),
            scene: self.scene.clone(),
        })
    }
}

/// `M:SS` under an hour, `H:MM:SS` after.
#[must_use]
pub fn format_elapsed(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// The port and password OBS itself keeps in `obs-websocket/config.json`, if its server is on.
#[must_use]
pub fn parse_obs_server_config(json: &str) -> Option<(u16, String)> {
    let value: Value = serde_json::from_str(json).ok()?;
    if !value.get("server_enabled").and_then(Value::as_bool)? {
        return None;
    }
    let port = u16::try_from(value.get("server_port")?.as_u64()?).ok()?;
    let password = if value
        .get("auth_required")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        value
            .get("server_password")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    } else {
        String::new()
    };
    Some((port, password))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_login_matches_the_obs_websocket_documentation_example() {
        // From obs-websocket's protocol document, "Creating an authentication string".
        assert_eq!(
            authentication(
                "supersecretpassword",
                "lM1GncleQOaCu9lT1yeUZhFYnqhsLLP1G5lAGo3ixaI=",
                "+IxH4CnCiqpX1rM9scsNynZzbOe4KhDeYcTNS3PDaeY="
            ),
            "1Ct943GAT+6YQUUX47Ia/ncufilbe6+oD6lY+5kaCu4="
        );
    }

    #[test]
    fn greeting_with_and_without_a_password_is_understood() {
        let hello = r#"{"op":0,"d":{"obsWebSocketVersion":"5.1.0","rpcVersion":1,"authentication":{"challenge":"c","salt":"s"}}}"#;
        assert_eq!(parse(hello), Message::Hello(Some(("c".into(), "s".into()))));
        let open = r#"{"op":0,"d":{"obsWebSocketVersion":"5.1.0","rpcVersion":1}}"#;
        assert_eq!(parse(open), Message::Hello(None));
        assert_eq!(parse("no es json"), Message::Other);
        assert_eq!(
            parse(r#"{"op":2,"d":{"negotiatedRpcVersion":1}}"#),
            Message::Identified
        );
        let identify: Value =
            serde_json::from_str(&identify(Some(("c", "s")), "clave")).unwrap_or_default();
        assert_eq!(identify["op"], 1);
        assert_eq!(identify["d"]["eventSubscriptions"], 69);
        assert!(identify["d"]["authentication"].is_string());
        let open: Value = serde_json::from_str(&super::identify(None, "")).unwrap_or_default();
        assert!(open["d"].get("authentication").is_none());
    }

    #[test]
    fn status_and_events_drive_the_pill() {
        let mut state = ObsState::default();
        assert_eq!(state.label(0), None);
        state.apply_response(
            "GetCurrentProgramScene",
            &json!({"currentProgramSceneName":"Juego"}),
            0,
        );
        state.apply_response(
            "GetRecordStatus",
            &json!({"outputActive":true,"outputPaused":false,"outputDuration":65_000}),
            1_000,
        );
        let label = state.label(11_000).unwrap_or_else(|| Label {
            live: true,
            paused: false,
            time: String::new(),
            scene: String::new(),
        });
        assert_eq!(
            (label.live, label.time.as_str(), label.scene.as_str()),
            (false, "1:15", "Juego")
        );
        // Going live takes the pill over from the recording.
        state.apply_event(
            "StreamStateChanged",
            &json!({"outputActive":true,"outputState":"OBS_WEBSOCKET_OUTPUT_STARTED"}),
            20_000,
        );
        assert!(
            state
                .label(25_000)
                .is_some_and(|l| l.live && l.time == "0:05")
        );
        state.apply_event("StreamStateChanged", &json!({"outputActive":false}), 30_000);
        state.apply_event(
            "RecordStateChanged",
            &json!({"outputActive":true,"outputState":"OBS_WEBSOCKET_OUTPUT_PAUSED"}),
            31_000,
        );
        assert!(state.label(32_000).is_some_and(|l| l.paused));
        state.apply_event(
            "CurrentProgramSceneChanged",
            &json!({"sceneName":"Charla"}),
            33_000,
        );
        assert_eq!(state.scene, "Charla");
        state.apply_event("RecordStateChanged", &json!({"outputActive":false}), 40_000);
        assert_eq!(state.label(41_000), None);
        state.apply_event("ExitStarted", &Value::Null, 50_000);
        assert_eq!(state, ObsState::default());
    }

    #[test]
    fn elapsed_time_reads_like_a_clock() {
        assert_eq!(format_elapsed(0), "0:00");
        assert_eq!(format_elapsed(59), "0:59");
        assert_eq!(format_elapsed(3661), "1:01:01");
    }

    #[test]
    fn obs_own_server_settings_give_the_port_and_password() {
        let on = r#"{"server_enabled":true,"server_port":4466,"auth_required":true,"server_password":"abc"}"#;
        assert_eq!(parse_obs_server_config(on), Some((4466, "abc".into())));
        let open = r#"{"server_enabled":true,"server_port":4455,"auth_required":false,"server_password":"viejo"}"#;
        assert_eq!(parse_obs_server_config(open), Some((4455, String::new())));
        assert_eq!(
            parse_obs_server_config(r#"{"server_enabled":false,"server_port":4455}"#),
            None
        );
        assert_eq!(parse_obs_server_config("{"), None);
    }
}
