use audio_engine::Profile;
use audio_harness::{
    sim::{self, SimConfig},
    udp::{self, UdpConfig},
    Report,
};
use backend_null::{NullBackend, NullConfig};
use std::{collections::BTreeMap, net::SocketAddr, path::PathBuf};
fn usage() -> String {
    "audio-harness sim|send|receive --profile listen|watch|live --seconds N --out PATH [--peer IP:PORT --bind IP:PORT] [--loopback] [--pace timer|null] [--preset quiet|wifi-busy|soak-stall|soak-startup --signal music|gaps|quiet|tone|sweep --startup-ms N --ppm N --loss 0.01 --reorder 0.05 --spike-ms 150 --seed 1094800177]".into()
}
fn run() -> Result<bool, String> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().ok_or_else(usage)?;
    if mode == "--help" || mode == "-h" {
        println!("{}", usage());
        return Ok(true);
    }
    let mut opts = BTreeMap::new();
    let mut loopback = false;
    while let Some(key) = args.next() {
        if key == "--loopback" {
            loopback = true;
            continue;
        }
        if ![
            "--startup-ms",
            "--preset",
            "--signal",
            "--profile",
            "--seconds",
            "--out",
            "--peer",
            "--bind",
            "--pace",
            "--ppm",
            "--loss",
            "--reorder",
            "--spike-ms",
            "--seed",
        ]
        .contains(&key.as_str())
        {
            return Err(format!("Unknown option {key}. {}", usage()));
        }
        let value = args.next().ok_or_else(usage)?;
        if opts.insert(key, value).is_some() {
            return Err("duplicate option".into());
        }
    }
    let get = |k: &str, default: &str| opts.get(k).cloned().unwrap_or_else(|| default.into());
    let number = |k: &str, d: &str| -> Result<f64, String> {
        get(k, d)
            .parse()
            .map_err(|_| format!("Invalid number for {k}"))
    };
    let profile: Profile = get("--profile", "listen").parse()?;
    let seconds = number("--seconds", "60")?;
    let seed = get("--seed", "1094800177")
        .parse::<u64>()
        .map_err(|e| e.to_string())?;
    let report: Report = if mode == "sim" {
        sim::run(SimConfig {
            profile,
            seconds,
            seed,
            ppm: number("--ppm", "200")?,
            loss: number("--loss", "0")?,
            reorder: number("--reorder", "0")?,
            spike_ms: number("--spike-ms", "0")?,
            preset: get("--preset", "quiet"),
            signal: get("--signal", "music").parse()?,
            disable_corrections: false,
            startup_ms: opts
                .get("--startup-ms")
                .map(|s| s.parse::<f64>().map_err(|e| e.to_string()))
                .transpose()?,
        })?
    } else {
        let parse = |k: &str| -> Result<SocketAddr, String> {
            opts.get(k)
                .ok_or_else(|| format!("{k} is required"))?
                .parse::<SocketAddr>()
                .map_err(|e| e.to_string())
        };
        let config = UdpConfig {
            bind: parse("--bind")?,
            peer: parse("--peer")?,
            profile,
            seconds,
            seed,
            loopback,
            startup_ms: opts
                .get("--startup-ms")
                .map(|s| s.parse::<f64>().map_err(|e| e.to_string()))
                .transpose()?,
            signal: get("--signal", "music").parse()?,
        };
        match mode.as_str() {
            "send" => udp::run_send(config)?,
            "receive" => match get("--pace", "timer").as_str() {
                "timer" => udp::run_receive(config)?,
                "null" => {
                    let backend = NullBackend::new(NullConfig {
                        clock_error_ppm: number("--ppm", "0")?,
                        ..NullConfig::default()
                    }).map_err(|e| e.to_string())?;
                    udp::run_receive_with_backend(config, &backend, &NullBackend::output_id())?
                }
                _ => return Err("pace must be timer or null; platform backends can use run_receive_with_backend".into()),
            },
            _ => return Err(usage()),
        }
    };
    let out = PathBuf::from(get("--out", "harness.local.json"));
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    std::fs::write(
        out,
        serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    println!("{}", report.summary());
    for reason in &report.reasons {
        println!("{reason}");
    }
    Ok(report.passed)
}
fn main() {
    match run() {
        Ok(true) => {}
        Ok(false) => std::process::exit(1),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2)
        }
    }
}
