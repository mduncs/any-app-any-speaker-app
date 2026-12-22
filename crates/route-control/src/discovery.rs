use crate::Machine;
use serde_json::Value;
use std::{net::IpAddr, time::Duration};

pub fn is_tailnet(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let b = ip.octets();
            b[0] == 100 && (64..=127).contains(&b[1])
        }
        IpAddr::V6(ip) => ip.segments()[0..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}
fn scalar(value: &Value) -> Option<String> {
    if let Some(s) = value.as_str() {
        Some(s.into())
    } else {
        value.as_u64().map(|v| v.to_string())
    }
}
pub fn parse_status(json: &str) -> Result<Vec<Machine>, String> {
    let value: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    if value["BackendState"] != "Running" {
        return Err(
            "Tailscale is not connected. Open Tailscale and connect to your tailnet.".into(),
        );
    }
    let own_user = scalar(&value["Self"]["UserID"])
        .ok_or("Tailscale did not report this computer's owner.")?;
    if value["Self"]["Tags"]
        .as_array()
        .is_some_and(|tags| !tags.is_empty())
    {
        return Err(
            "Tagged computers are not supported. Use a computer owned by your tailnet user.".into(),
        );
    }
    let mut nodes = vec![(&value["Self"], true)];
    if let Some(peers) = value["Peer"].as_object() {
        nodes.extend(peers.values().map(|v| (v, false)));
    }
    let mut result = vec![];
    for (node, is_self) in nodes {
        if node["Tags"].as_array().is_some_and(|tags| !tags.is_empty()) {
            continue;
        }
        let Some(user_id) = scalar(&node["UserID"]) else {
            continue;
        };
        if user_id != own_user {
            continue;
        }
        let Some(address) = node["TailscaleIPs"].as_array().and_then(|ips| {
            ips.iter()
                .filter_map(Value::as_str)
                .filter_map(|s| s.parse::<IpAddr>().ok())
                .find(|ip| is_tailnet(*ip))
        }) else {
            continue;
        };
        let Some(id) = node["ID"].as_str() else {
            continue;
        };
        result.push(Machine {
            media_available: None,
            console_locked: false,
            network: None,
            id: id.into(),
            name: node["HostName"].as_str().unwrap_or("Machine").into(),
            platform: node["OS"].as_str().unwrap_or("unknown").into(),
            address: address.to_string(),
            online: is_self || node["Online"].as_bool().unwrap_or(false),
            enabled: true,
            connected: is_self,
            is_self,
            user_id,
            mac_address: None,
            link: if is_self { "local" } else { "tailnet" }.into(),
            control_port: 47310,
            media_port: 47311,
        });
    }
    if !result.iter().any(|m| m.is_self) {
        return Err("Tailscale did not report a usable address for this computer.".into());
    }
    Ok(result)
}
pub fn verify_whois(
    json: &str,
    expected_user: &str,
    expected_id: &str,
    address: IpAddr,
) -> Result<(), String> {
    let value: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    if value["Node"]["Tags"]
        .as_array()
        .is_some_and(|tags| !tags.is_empty())
    {
        return Err(
            "Tagged computers are not supported. Use a computer owned by your tailnet user.".into(),
        );
    }
    if scalar(&value["Node"]["User"]).as_deref() != Some(expected_user)
        || scalar(&value["UserProfile"]["ID"]).as_deref() != Some(expected_user)
        || value["Node"]["StableID"].as_str() != Some(expected_id)
        // Tailscale includes this field for Self, but omits it for normal peers.
        || value["Node"]["MachineAuthorized"].as_bool() == Some(false)
        || !value["Node"]["Addresses"].as_array().is_some_and(|ips| {
            ips.iter()
                .filter_map(Value::as_str)
                .filter_map(|s| s.split('/').next()?.parse::<IpAddr>().ok())
                .any(|ip| ip == address)
        })
    {
        return Err("This computer is not authorised as the same tailnet user.".into());
    }
    Ok(())
}
async fn tailscale(args: &[&str]) -> Result<String, String> {
    #[cfg(windows)]
    let candidates = ["tailscale", "C:\\Program Files\\Tailscale\\tailscale.exe"];
    #[cfg(not(windows))]
    // Apps opened from Finder don't get the shell's PATH, and the Tailscale app's own binary, run as a
    // command from there, prints "The Tailscale GUI failed to start" instead of JSON. Try the usual CLIs first.
    let candidates = [
        "tailscale",
        "/opt/homebrew/bin/tailscale",
        "/usr/local/bin/tailscale",
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
    ];
    let mut output = None;
    for program in candidates {
        let mut command = tokio::process::Command::new(program);
        #[cfg(windows)]
        {
            command.creation_flags(0x08000000);
        }
        command.args(args).kill_on_drop(true);
        match tokio::time::timeout(Duration::from_secs(3), command.output()).await {
            Ok(Ok(result)) => {
                output = Some(result);
                break;
            }
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Ok(Err(e)) => return Err(format!("Could not run Tailscale: {e}")),
            Err(_) => return Err("Tailscale took too long to answer.".into()),
        }
    }
    let output = output.ok_or("Could not find Tailscale. Install or open the Tailscale app.")?;
    if !output.status.success() {
        return Err("Tailscale could not verify the connection. Check that it is running.".into());
    }
    String::from_utf8(output.stdout).map_err(|e| e.to_string())
}
pub struct DiscoveryReport {
    pub machines: Vec<Machine>,
    pub problems: Vec<crate::Problem>,
}
pub struct DiscoveryFailure {
    pub message: String,
    pub revoked: bool,
    /// A successful status/negative whois remains authoritative even when a later command fails.
    pub known_peers: Option<Vec<String>>,
    pub refused_peers: Vec<String>,
}
impl DiscoveryFailure {
    fn unavailable(message: String) -> Self {
        Self {
            message,
            revoked: false,
            known_peers: None,
            refused_peers: vec![],
        }
    }
    fn revoked(message: String) -> Self {
        Self {
            message,
            revoked: true,
            known_peers: None,
            refused_peers: vec![],
        }
    }
}
pub async fn discover() -> Result<Vec<Machine>, String> {
    discover_report()
        .await
        .map(|r| r.machines)
        .map_err(|e| e.message)
}
const WHOIS_CACHE_TTL: Duration = Duration::from_secs(120);

type WhoisKey = (String, String, String);

#[derive(Default)]
struct WhoisCache {
    entries: std::collections::BTreeMap<WhoisKey, (std::time::Instant, String)>,
}

static WHOIS_CACHE: std::sync::LazyLock<std::sync::Mutex<WhoisCache>> =
    std::sync::LazyLock::new(Default::default);

pub async fn discover_report() -> Result<DiscoveryReport, DiscoveryFailure> {
    discover_using_cached(
        |args: Vec<String>| async move {
            let refs: Vec<_> = args.iter().map(String::as_str).collect();
            tailscale(&refs).await
        },
        Some(&WHOIS_CACHE),
        std::time::Instant::now(),
    )
    .await
}
#[cfg(test)]
async fn discover_using<F, Fut>(run: F) -> Result<DiscoveryReport, DiscoveryFailure>
where
    F: FnMut(Vec<String>) -> Fut,
    Fut: std::future::Future<Output = Result<String, String>>,
{
    discover_using_cached(run, None, std::time::Instant::now()).await
}
async fn discover_using_cached<F, Fut>(
    mut run: F,
    cache: Option<&std::sync::Mutex<WhoisCache>>,
    now: std::time::Instant,
) -> Result<DiscoveryReport, DiscoveryFailure>
where
    F: FnMut(Vec<String>) -> Fut,
    Fut: std::future::Future<Output = Result<String, String>>,
{
    let json = match run(vec!["status".into(), "--json".into()]).await {
        Ok(json) => json,
        Err(message) => {
            if let Some(cache) = cache {
                cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entries
                    .clear();
            }
            return Err(DiscoveryFailure::unavailable(message));
        }
    };
    let machines = parse_status(&json).map_err(|message| {
        if let Some(cache) = cache {
            cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entries
                .clear();
        }
        if message.starts_with("Tagged") {
            DiscoveryFailure::revoked(message)
        } else {
            DiscoveryFailure::unavailable(message)
        }
    })?;
    let own = machines.iter().find(|m| m.is_self).unwrap();
    let raw: Value =
        serde_json::from_str(&json).map_err(|e| DiscoveryFailure::unavailable(e.to_string()))?;
    let mut problems = vec![];
    if let Some(peers) = raw["Peer"].as_object() {
        for peer in peers
            .values()
            // One Funnel relay also appears online. It is not an audio
            // destination. Only suppress the warning; parse_status continues
            // to exclude every tagged peer from the audio trust boundary.
            .filter(|p| p["Online"].as_bool() != Some(false))
            .filter(|p| p["Tags"].as_array().is_some_and(|tags| !tags.is_empty()))
            .filter(|p| {
                p["HostName"].as_str() != Some("funnel-ingress-node")
                    || !p["Tags"].as_array().is_some_and(|tags| {
                        tags.len() == 1 && tags[0].as_str() == Some("tag:ingress")
                    })
            })
        {
            problems.push(crate::Problem::new(
                "peer_authorisation",
                format!(
                    "{} is tagged and was refused. Tagged computers are not supported.",
                    peer["HostName"].as_str().unwrap_or("This computer")
                ),
                None,
                peer["ID"].as_str().map(str::to_string),
            ));
        }
    }
    let keys: Vec<WhoisKey> = machines
        .iter()
        .map(|m| (m.address.clone(), m.id.clone(), own.user_id.clone()))
        .collect();
    let mut results: Vec<Option<Result<String, String>>> = vec![None; machines.len()];
    if let Some(cache) = cache {
        let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        for (idx, key) in keys.iter().enumerate() {
            if let Some((cached_at, json)) = guard.entries.get(key) {
                if now.saturating_duration_since(*cached_at) < WHOIS_CACHE_TTL {
                    results[idx] = Some(Ok(json.clone()));
                }
            }
        }
    }
    let mut pending_indices = vec![];
    let mut pending_futs = vec![];
    for (idx, machine) in machines.iter().enumerate() {
        if results[idx].is_none() {
            pending_indices.push(idx);
            pending_futs.push(run(vec![
                "whois".into(),
                "--json".into(),
                machine.address.clone(),
            ]));
        }
    }
    let fetched = futures_util::future::join_all(pending_futs).await;
    for (idx, result) in pending_indices.into_iter().zip(fetched) {
        results[idx] = Some(result);
    }
    if let Some(cache) = cache {
        let active: std::collections::BTreeSet<&WhoisKey> = keys.iter().collect();
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.retain(|k, _| active.contains(k));
        for (key, res) in keys.iter().zip(results.iter()) {
            if let Some(Ok(json)) = res {
                guard
                    .entries
                    .entry(key.clone())
                    .and_modify(|(ts, val)| {
                        if now.saturating_duration_since(*ts) >= WHOIS_CACHE_TTL || val != json {
                            *ts = now;
                            *val = json.clone();
                        }
                    })
                    .or_insert_with(|| (now, json.clone()));
            }
        }
    }
    let mut verified = vec![];
    let mut refused = vec![];
    for (machine, result) in machines.iter().zip(results) {
        // Command failure is uncertainty. A successful negative whois revokes now.
        let json = match result.unwrap() {
            Ok(json) => json,
            Err(message) => {
                let mut failure = DiscoveryFailure::unavailable(message);
                failure.known_peers = Some(
                    machines
                        .iter()
                        .filter(|m| !m.is_self)
                        .map(|m| m.id.clone())
                        .collect(),
                );
                failure.refused_peers = refused;
                return Err(failure);
            }
        };
        let address = machine
            .address
            .parse()
            .map_err(|_| DiscoveryFailure::revoked("Invalid Tailscale address.".into()))?;
        match verify_whois(&json, &own.user_id, &machine.id, address) {
            Ok(()) => verified.push(machine.clone()),
            Err(message) if machine.is_self => {
                if let Some(cache) = cache {
                    cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .entries
                        .clear();
                }
                return Err(DiscoveryFailure::revoked(message));
            }
            Err(message) => {
                refused.push(machine.id.clone());
                problems.push(crate::Problem::new(
                    "peer_authorisation",
                    message,
                    None,
                    Some(machine.id.clone()),
                ));
            }
        }
    }
    Ok(DiscoveryReport {
        machines: verified,
        problems,
    })
}
pub async fn authorize(machine: &Machine, address: IpAddr, own_user: &str) -> Result<(), String> {
    if !is_tailnet(address) || machine.address.parse::<IpAddr>().ok() != Some(address) {
        return Err("Control connections must use a known tailnet address.".into());
    }
    verify_whois(
        &tailscale(&["whois", "--json", &address.to_string()]).await?,
        own_user,
        &machine.id,
        address,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn whois(id: &str, user: u64, ip: &str) -> String {
        json!({"Node":{"StableID":id,"User":user,"Addresses":[format!("{ip}/32")]},"UserProfile":{"ID":user}}).to_string()
    }
    fn status() -> Value {
        json!({"BackendState":"Running","Self":{"ID":"self","UserID":1,"TailscaleIPs":["100.64.0.1"]},"Peer":{
        "b":{"ID":"b","UserID":1,"TailscaleIPs":["100.64.0.2"]},"c":{"ID":"c","UserID":1,"TailscaleIPs":["100.64.0.3"]},
        "other":{"ID":"other","UserID":2,"TailscaleIPs":["100.64.0.4"]},"tagged":{"ID":"tagged","UserID":1,"Tags":["tag:server"],"TailscaleIPs":["100.64.0.5"]}}})
    }
    #[tokio::test]
    async fn negative_authorisation_survives_a_later_command_failure() {
        let mut replies = std::collections::VecDeque::from(vec![
            Ok(status().to_string()),
            Ok(whois("self", 1, "100.64.0.1")),
            Ok(whois("b", 2, "100.64.0.2")),
            Err("Tailscale timed out".into()),
        ]);
        let error = match discover_using(|_| std::future::ready(replies.pop_front().unwrap())).await
        {
            Err(e) => e,
            Ok(_) => panic!("expected the injected failure"),
        };
        assert!(!error.revoked);
        assert_eq!(error.known_peers, Some(vec!["b".into(), "c".into()]));
        assert_eq!(error.refused_peers, vec!["b"]);
    }
    #[tokio::test]
    async fn tagged_local_identity_is_revocation_not_transient_failure() {
        let mut value = status();
        value["Self"]["Tags"] = json!(["tag:server"]);
        let error = match discover_using(|_| std::future::ready(Ok(value.to_string()))).await {
            Err(e) => e,
            Ok(_) => panic!("tagged self was accepted"),
        };
        assert!(error.revoked);
        assert!(error.message.contains("Tagged"));
    }
    #[tokio::test]
    async fn tagged_peers_stay_excluded_and_funnel_warnings_are_silent() {
        let mut value = status();
        value["Peer"]["tagged"]["Online"] = json!(true);
        value["Peer"]["infra"] = json!({"ID":"infra", "Tags":["tag:ingress"],
            "Online":false, "UserID":1, "TailscaleIPs":["100.64.0.6"]});
        value["Peer"]["ingress"] = json!({"ID":"ingress","Tags":["tag:ingress"],
            "HostName":"funnel-ingress-node","Online":true,"UserID":1,"TailscaleIPs":["100.64.0.7"]});
        value["Peer"]["server"] = json!({"ID":"server","Tags":["tag:ingress"],
            "HostName":"my-server","Online":true,"UserID":1,"TailscaleIPs":["100.64.0.8"]});
        let mut replies = std::collections::VecDeque::from(vec![
            Ok(value.to_string()),
            Ok(whois("self", 1, "100.64.0.1")),
            Ok(whois("b", 1, "100.64.0.2")),
            Ok(whois("c", 1, "100.64.0.3")),
        ]);
        let report =
            match discover_using(|_| std::future::ready(replies.pop_front().unwrap())).await {
                Ok(r) => r,
                Err(e) => panic!("{}", e.message),
            };
        assert_eq!(report.machines.len(), 3);
        assert_eq!(report.problems.len(), 2);
        assert!(report
            .problems
            .iter()
            .any(|p| p.machine_id.as_deref() == Some("server")));
        assert!(report
            .problems
            .iter()
            .any(|p| p.message.contains("tagged") && p.machine_id.as_deref() == Some("tagged")));
    }
    #[tokio::test]
    async fn whois_cache_skips_unchanged_peers_until_ttl_or_address_change() {
        let cache = std::sync::Mutex::new(WhoisCache::default());
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let t0 = std::time::Instant::now();
        let run = |args: Vec<String>| {
            let reply = if args[0] == "status" {
                status().to_string()
            } else {
                calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                match args[2].as_str() {
                    "100.64.0.1" => whois("self", 1, "100.64.0.1"),
                    "100.64.0.2" => whois("b", 1, "100.64.0.2"),
                    "100.64.0.3" => whois("c", 1, "100.64.0.3"),
                    other => panic!("unexpected whois address: {other}"),
                }
            };
            std::future::ready(Ok(reply))
        };
        let r1 = discover_using_cached(run, Some(&cache), t0)
            .await
            .unwrap_or_else(|e| panic!("{}", e.message));
        assert_eq!(r1.machines.len(), 3);
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 3);

        // Within TTL, zero whois commands run.
        let r2 = discover_using_cached(run, Some(&cache), t0 + Duration::from_secs(30))
            .await
            .unwrap_or_else(|e| panic!("{}", e.message));
        assert_eq!(r2.machines.len(), 3);
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 3);

        // Changed peer address invalidates only that peer.
        let changed = |args: Vec<String>| {
            let reply = if args[0] == "status" {
                let mut s = status();
                s["Peer"]["b"]["TailscaleIPs"] = json!(["100.64.0.99"]);
                s.to_string()
            } else {
                calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                assert_eq!(args[2], "100.64.0.99");
                whois("b", 1, "100.64.0.99")
            };
            std::future::ready(Ok(reply))
        };
        let r3 = discover_using_cached(changed, Some(&cache), t0 + Duration::from_secs(40))
            .await
            .unwrap_or_else(|e| panic!("{}", e.message));
        assert_eq!(r3.machines.len(), 3);
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 4);

        // Past TTL, all 3 peers re-verify.
        let r4 = discover_using_cached(
            run,
            Some(&cache),
            t0 + WHOIS_CACHE_TTL + Duration::from_secs(1),
        )
        .await
        .unwrap_or_else(|e| panic!("{}", e.message));
        assert_eq!(r4.machines.len(), 3);
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 7);
    }
}
