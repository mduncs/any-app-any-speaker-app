//! Authenticated loopback client only. No engine or backend dependencies.
use reqwest::blocking::Client;
use serde_json::Value;
use std::{fs, io::Read, path::PathBuf, time::Duration};

pub struct Api {
    client: Client,
    base: String,
    token_file: PathBuf,
}

// The webview can choose a pairing operation, never a peer, endpoint or key.
// The service checks the displayed code against the current pending exchange.
fn nearby_request(body: &Value) -> bool {
    let Some(fields) = body.as_object() else { return false };
    match fields.get("action").and_then(Value::as_str) {
        Some("start" | "cancel" | "resume" | "forget") => fields.len() == 1,
        Some("approve") => {
            fields.len() == 2 && fields.get("code").and_then(Value::as_str)
                .is_some_and(|code| code.len() == 8 && code.bytes().all(|b| b.is_ascii_digit()))
        }
        _ => false,
    }
}

impl Api {
    pub fn local() -> Result<Self, String> {
        let root =
            std::env::var_os("APPDATA").ok_or("Windows hasn't provided the app data folder.")?;
        Self::new(
            47312,
            PathBuf::from(root).join("any-app-any-speaker/api-token"),
        )
    }

    fn new(port: u16, token_file: PathBuf) -> Result<Self, String> {
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(3))
            .build()
            .map_err(|_| "The local connection couldn't be prepared.")?;
        Ok(Self {
            client,
            base: format!("http://127.0.0.1:{port}/v1"),
            token_file,
        })
    }

    pub fn request(&self, action: &str, body: Option<Value>) -> Result<Value, String> {
        // Never accept a URL/path from the webview. Read parameters are typed
        // and inserted through reqwest's query encoder, never string interpolation.
        let read = matches!(action, "state" | "levels" | "history" | "icon");
        if !matches!(action, "state" | "levels" | "history" | "icon" | "input" | "places" | "route" | "unroute" | "app" | "rules" | "settings" | "bring-here" | "shutdown" | "nearby")
            || (action == "nearby" && !body.as_ref().is_some_and(nearby_request))
            || (matches!(action, "state" | "levels") && body.is_some())
            || (!read && !body.as_ref().is_some_and(Value::is_object))
        {
            return Err("That action isn't available here.".into());
        }
        let mut queries: Vec<(String, String)> = Vec::new();
        let path = if action == "icon" {
            let id = body.as_ref().and_then(|b| b.get("icon_id")).and_then(Value::as_str)
                .filter(|id| id.len() == 16 && id.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)))
                .ok_or("That icon isn't available.")?;
            format!("icons/{id}")
        } else if action == "history" {
            let object = body.as_ref().and_then(Value::as_object).ok_or("That history isn't available.")?;
            let route = object.get("route_id").and_then(Value::as_str);
            let machine = object.get("machine_id").and_then(Value::as_str);
            let (key, id) = match (route, machine) {
                (Some(id), None) => ("route_id", id),
                (None, Some(id)) => ("machine_id", id),
                _ => return Err("Choose one route or machine history.".into()),
            };
            if id.is_empty() || id.len() > 512 { return Err("That history isn't available.".into()); }
            queries.push((key.into(), id.into()));
            if let Some(since) = object.get("since_t_ms") {
                queries.push(("since_t_ms".into(), since.as_u64().ok_or("That history time isn't available.")?.to_string()));
            }
            "history".into()
        } else { action.into() };
        let token = fs::read_to_string(&self.token_file)
            .map_err(|_| "The sound service isn't ready yet.")?;
        let token = token.trim();
        if token.is_empty() || token.contains(['\r', '\n']) {
            return Err("The sound service's sign-in file needs to be repaired.".into());
        }
        let url = format!("{}/{path}", self.base);
        let request = if read {
            self.client.get(url).query(&queries)
        } else {
            self.client.post(url).json(&body)
        };
        let response = request
            .bearer_auth(token)
            .send()
            .map_err(|_| "The sound service isn't responding.")?;
        let status = response.status();
        if status.as_u16() == 401 {
            return Err("The sound service didn't accept its sign-in file. Restart the service and try again.".into());
        }
        if action == "shutdown" && matches!(status.as_u16(), 404 | 405) {
            return Err("This sound service can't stop from the app yet. Update the service, then try Quit again. Closing the window leaves sound running.".into());
        }
        if action == "shutdown" && status.is_success() { return Ok(Value::Null); }
        if status.is_redirection() {
            return Err("The sound service sent an unexpected reply.".into());
        }
        let icon_reply = action == "icon" && status.is_success();
        if icon_reply && response.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(|v| v.split(';').next().unwrap_or("").trim()) != Some("image/png") {
            return Err("The sound service sent an unreadable icon.".into());
        }
        let limit = if icon_reply { 49_152 } else { 1_048_576 };
        let mut bytes = Vec::new();
        response
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "The sound service's reply couldn't be read.")?;
        if bytes.len() as u64 > limit {
            return Err("The sound service's reply was too large.".into());
        }
        if icon_reply {
            if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") { return Err("The sound service sent an unreadable icon.".into()); }
            return Ok(serde_json::json!(bytes));
        }
        let data: Value = serde_json::from_slice(&bytes)
            .map_err(|_| "The sound service sent an unreadable reply.")?;
        if !status.is_success() {
            let message = data
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("The sound service couldn't make that change.");
            // Don't let a malformed server reply echo credentials into the UI.
            return Err(message.replace(token, "[hidden]"));
        }
        if action == "history" {
            if data.get("samples").is_some_and(Value::is_array) { return Ok(data); }
            return Err("The sound service sent incomplete history.".into());
        }
        if action=="levels" {
            if ["apps","outputs","routes"].iter().all(|key|data.get(*key).is_some_and(Value::is_array)) {return Ok(data);}
            return Err("The sound service sent incomplete meters.".into());
        }
        if !data.get("apps").is_some_and(Value::is_array)
            || !data.get("machines").is_some_and(Value::is_array)
            || !data.get("outputs").is_some_and(Value::is_array)
            || !data.get("routes").is_some_and(Value::is_array)
            || !data.get("rules").is_some_and(Value::is_object)
            || !data.get("settings").is_some_and(Value::is_object)
            || !data.get("this_machine_id").is_some_and(Value::is_string)
        {
            return Err(
                "The sound service sent an incomplete update. Try updating the service.".into(),
            );
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::atomic::{AtomicUsize, Ordering},
        thread,
    };
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    fn fake(status: &str, reply: &str) -> (Api, thread::JoinHandle<String>, PathBuf) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("test-results")
            .join(format!(
                "token-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "test-only-secret\n").unwrap();
        let response = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.to_ascii_lowercase().starts_with("content-length:") {
                    length = line.split(':').nth(1).unwrap().trim().parse().unwrap();
                }
                request.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            request.push_str(&String::from_utf8(body).unwrap());
            stream.write_all(response.as_bytes()).unwrap();
            request
        });
        (Api::new(port, file.clone()).unwrap(), handle, file)
    }

    const STATE: &str = r#"{"this_machine_id":"pc","revision":7,"machines":[],"apps":[],"outputs":[],"routes":[],"rules":{},"settings":{}}"#;

    #[test]
    fn nearby_only_accepts_known_operations_and_an_exact_approval() {
        use serde_json::json;
        for action in ["start", "cancel", "resume", "forget"] {
            assert!(nearby_request(&json!({"action": action})));
        }
        let api = Api::new(1, PathBuf::from("missing-token")).unwrap();
        for body in [
            json!({"action":"open"}), json!({"action":"start","peer":"unknown"}),
            json!({"action":"approve"}), json!({"action":"approve","code":12345678}),
            json!({"action":"approve","code":"1234567"}), json!({"action":"approve","code":"12345678 "}),
            json!({"action":"approve","code":"0012x678"}), json!({"action":"cancel","code":"00123456"}),
        ] {
            assert!(api.request("nearby", Some(body)).unwrap_err().contains("isn't available"));
        }
        let (api, server, file) = fake("200 OK", STATE);
        let body = json!({"action":"approve","code":"00123456"});
        api.request("nearby", Some(body.clone())).unwrap();
        let request = server.join().unwrap();
        assert!(request.starts_with("POST /v1/nearby HTTP/1.1\r\n"));
        assert!(request.ends_with(&body.to_string()));
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn authenticated_bootstrap_and_write_use_exact_contract() {
        for (action, body, method) in [
            ("state", None, "GET"),
            (
                "bring-here",
                Some(serde_json::json!({"machine_id":"pc"})),
                "POST",
            ),
            (
                "app",
                Some(serde_json::json!({"machine_id":"pc","app_id":"music","volume":0.6})),
                "POST",
            ),
        ] {
            let mut reply: Value = serde_json::from_str(STATE).unwrap();
            if action == "bring-here" {
                reply["notice"] = "Moved 5 apps here. Discord is private and stayed.".into();
            }
            let (api, server, file) = fake("200 OK", &reply.to_string());
            let received = api.request(action, body.clone()).unwrap();
            assert_eq!(received["revision"], 7);
            assert_eq!(received.get("notice"), reply.get("notice"));
            let request = server.join().unwrap();
            assert!(request.starts_with(&format!("{method} /v1/{action} HTTP/1.1\r\n")));
            assert!(request
                .to_ascii_lowercase()
                .contains("authorization: bearer test-only-secret\r\n"));
            if let Some(body) = body {
                assert!(request.ends_with(&body.to_string()));
            }
            fs::remove_file(file).unwrap();
        }
    }

    #[test]
    fn levels_are_an_authenticated_read_with_a_volatile_shape() {
        let (api, server, file)=fake("200 OK",r#"{"apps":[],"outputs":[],"routes":[]}"#);
        assert_eq!(api.request("levels",None).unwrap()["routes"],serde_json::json!([]));
        let request=server.join().unwrap();
        assert!(request.starts_with("GET /v1/levels HTTP/1.1\r\n"));
        assert!(request.to_ascii_lowercase().contains("authorization: bearer test-only-secret\r\n"));
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn errors_are_words_and_credentials_stay_native() {
        for (status, reply, expected) in [
            (
                "409 Conflict",
                r#"{"error":{"message":"That speaker is asleep."}}"#,
                "That speaker is asleep.",
            ),
            ("401 Unauthorized", "{}", "The sound service didn't accept"),
            ("302 Found", "{}", "unexpected reply"),
            ("200 OK", "no json", "unreadable reply"),
            ("200 OK", "{}", "incomplete update"),
            (
                "400 Bad Request",
                r#"{"error":{"message":"test-only-secret is invalid"}}"#,
                "[hidden] is invalid",
            ),
        ] {
            let (api, server, file) = fake(status, reply);
            let error = api.request("state", None).unwrap_err();
            assert!(error.contains(expected), "{error}");
            assert!(!error.contains("test-only-secret"));
            server.join().unwrap();
            fs::remove_file(file).unwrap();
        }
    }

    #[test]
    fn shutdown_is_authenticated_post_and_supports_empty_reply_and_old_service() {
        for (status, reply, success) in [("204 No Content", "", true), ("200 OK", "{}", true), ("404 Not Found", "missing", false), ("405 Method Not Allowed", "", false)] {
            let (api, server, file) = fake(status, reply);
            let result = api.request("shutdown", Some(serde_json::json!({})));
            if success { assert_eq!(result.unwrap(), Value::Null); }
            else { assert!(result.unwrap_err().contains("Update the service")); }
            let request = server.join().unwrap();
            assert!(request.starts_with("POST /v1/shutdown HTTP/1.1\r\n"));
            assert!(request.to_lowercase().contains("authorization: bearer test-only-secret"));
            assert!(request.ends_with("{}"));
            fs::remove_file(file).unwrap();
        }
    }

    #[test]
    fn places_and_incremental_history_use_authenticated_contract() {
        let body=serde_json::json!({"machine_id":"pc","app_id":"music","home":true,"destinations":[],"profile":null});
        let (api, server, file)=fake("200 OK",STATE);
        api.request("places",Some(body.clone())).unwrap();
        let request=server.join().unwrap();
        assert!(request.starts_with("POST /v1/places HTTP/1.1"));
        assert!(request.ends_with(&body.to_string()));
        fs::remove_file(file).unwrap();
        let (api, server, file)=fake("200 OK",r#"{"samples":[],"interval_ms":1000,"capacity":600}"#);
        api.request("history",Some(serde_json::json!({"route_id":"a&b","since_t_ms":123}))).unwrap();
        let request=server.join().unwrap();
        assert!(request.starts_with("GET /v1/history?route_id=a%26b&since_t_ms=123 HTTP/1.1"));
        assert!(request.to_lowercase().contains("authorization: bearer test-only-secret"));
        fs::remove_file(file).unwrap();
        let api=Api::new(1,PathBuf::from("missing-token")).unwrap();
        for body in [serde_json::json!({}),serde_json::json!({"route_id":"a","machine_id":"b"}),serde_json::json!({"machine_id":"a","since_t_ms":-1})] {
            assert!(api.request("history",Some(body)).is_err());
        }
        assert!(api.request("icon",Some(serde_json::json!({"icon_id":"../api-token"}))).unwrap_err().contains("icon"));
    }

    #[test]
    fn cannot_choose_a_host_or_invent_an_action() {
        let api = Api::new(1, PathBuf::from("missing-token")).unwrap();
        assert!(api
            .request("http://example.org", None)
            .unwrap_err()
            .contains("isn't available"));
        assert!(api.request("state", Some(Value::Null)).is_err());
        assert!(api.request("route", None).is_err());
        assert!(api.request("state", None).unwrap_err().contains("isn't ready"));
    }
}
