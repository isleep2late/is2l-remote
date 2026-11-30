use hbb_common::{config::Config, log};
use std::{process::Command, thread, time::Duration};

pub const OPTION: &str = "voice-call-mic";
pub const SOURCE: &str = "is2l_phone_mic";
pub const STREAM: &str = "is2l-voice-call";

fn run(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn listed(list: &str, name: &str) -> bool {
    list.lines().any(|l| l.split('\t').nth(1) == Some(name))
}

fn stream_ports(outputs: &str) -> Vec<String> {
    let prefix = format!("{STREAM}:");
    outputs
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with(&prefix))
        .map(str::to_owned)
        .collect()
}

fn mic_port(port: &str) -> String {
    let channel = port.rsplit('_').next().unwrap_or("FL");
    format!("{SOURCE}:input_{channel}")
}

fn other_links(links: &str) -> Vec<(String, String)> {
    let prefix = format!("{STREAM}:");
    let mic = format!("{SOURCE}:");
    let mut port = None;
    let mut found = Vec::new();
    for line in links.lines() {
        if !line.starts_with(' ') {
            port = Some(line.trim()).filter(|p| p.starts_with(&prefix));
        } else if let (Some(p), Some(target)) = (port, line.trim().strip_prefix("|-> ")) {
            if !target.starts_with(&mic) {
                found.push((p.to_owned(), target.to_owned()));
            }
        }
    }
    found
}

fn ensure_source() -> bool {
    if run("pw-link", &["--version"]).is_none() {
        return false;
    }
    if run("pactl", &["list", "short", "sources"])
        .map(|l| listed(&l, SOURCE))
        .unwrap_or(false)
    {
        return true;
    }
    run(
        "pactl",
        &[
            "load-module",
            "module-null-sink",
            "media.class=Audio/Source/Virtual",
            &format!("sink_name={SOURCE}"),
            "channel_map=front-left,front-right",
            "sink_properties=device.description=is2l-Phone-Mic",
        ],
    )
    .is_some()
}

pub fn stream_name() -> Option<String> {
    if !crate::is_server() || Config::get_option(OPTION) == "N" {
        return None;
    }
    if !ensure_source() {
        log::warn!("phone mic: no virtual microphone, voice call audio stays on the default output");
        return None;
    }
    Some(STREAM.to_owned())
}

pub fn route() {
    thread::spawn(|| {
        for _ in 0..30 {
            thread::sleep(Duration::from_millis(100));
            let ports = run("pw-link", &["-o"])
                .map(|o| stream_ports(&o))
                .unwrap_or_default();
            if ports.is_empty() {
                continue;
            }
            for port in &ports {
                run("pw-link", &[port, &mic_port(port)]);
            }
            for (port, target) in run("pw-link", &["-l", "-o"])
                .map(|l| other_links(&l))
                .unwrap_or_default()
            {
                run("pw-link", &["-d", &port, &target]);
            }
            return;
        }
        log::warn!("phone mic: the voice call stream did not appear, nothing was routed");
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_source_by_exact_name() {
        let list = "49\talsa_input.pci\tPipeWire\ts32le 2ch 48000Hz\tSUSPENDED\n\
                    1531\tis2l_phone_mic\tPipeWire\tfloat32le 2ch 48000Hz\tRUNNING\n";
        assert!(listed(list, SOURCE));
        assert!(!listed(list, "is2l_phone"));
        assert!(!listed("", SOURCE));
    }

    #[test]
    fn picks_the_voice_call_ports_and_their_microphone_inputs() {
        let outputs = "auto_null:monitor_FL\nis2l-voice-call:output_FL\nis2l-voice-call:output_FR\nRustDesk:output_FL\n";
        let ports = stream_ports(outputs);
        assert_eq!(ports, ["is2l-voice-call:output_FL", "is2l-voice-call:output_FR"]);
        assert_eq!(mic_port(&ports[1]), "is2l_phone_mic:input_FR");
    }

    #[test]
    fn lists_only_links_that_leave_the_microphone() {
        let links = "is2l-voice-call:output_FL\n  |-> auto_null:playback_FL\n  |-> is2l_phone_mic:input_FL\n\
                     RustDesk:output_FL\n  |-> auto_null:playback_FL\n\
                     is2l-voice-call:output_FR\n  |-> is2l_phone_mic:input_FR\n";
        assert_eq!(
            other_links(links),
            [(
                "is2l-voice-call:output_FL".to_owned(),
                "auto_null:playback_FL".to_owned()
            )]
        );
    }
}
