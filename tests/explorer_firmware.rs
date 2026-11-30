//! The encoder must reproduce, byte for byte, frames produced by the Explorer
//! firmware's own `send_data_packet()` compiled for the host
//! (`tools/fw_golden/gen.sh`), and the Observer-equivalent decoder must
//! recover every input from them.

use anyshake_spsc_bridge::explorer::{
    decode_packet, encode_frame, packet_delay_word, DeviceConfig, GnssStatus, Sensors, Variables,
};

struct Case {
    sensors: Sensors,
    rate: u32,
    interval: u32,
    gnss: bool,
    timestamp_ms: i64,
    delay_us: i64,
    vars: Variables,
    channels: Vec<(usize, Vec<i32>)>,
    frame: Vec<u8>,
}

fn cases() -> Vec<Case> {
    let text = include_str!("data/explorer_fw_golden.txt");
    let mut out = Vec::new();
    let mut lines = text.lines().filter(|l| !l.starts_with('#')).peekable();
    while let Some(head) = lines.next() {
        let c: Vec<&str> = head.split(' ').collect();
        assert_eq!(c[0], "case");
        let v: Vec<u32> = lines.next().unwrap()["var ".len()..]
            .split(' ')
            .map(|x| x.parse().unwrap())
            .collect();
        let f = f32::from_bits;
        let vars = Variables {
            device_id: v[0],
            latitude: f(v[1]),
            longitude: f(v[2]),
            elevation: f(v[3]),
            temperature: f(v[4]),
            gnss: GnssStatus {
                hdop: Some(f(v[5])),
                satellites: v[6] as u8,
                locked: v[7] == 1,
                fix_valid: v[8] == 1,
                time_valid: v[9] == 1,
                pps_age_s: if v[10] == 65535 {
                    None
                } else {
                    Some(v[10] as u16)
                },
            },
        };
        let mut channels = Vec::new();
        while lines.peek().is_some_and(|l| l.starts_with("ch ")) {
            let mut it = lines.next().unwrap()[3..].split(' ');
            let id: usize = it.next().unwrap().parse().unwrap();
            channels.push((id, it.map(|x| x.parse().unwrap()).collect()));
        }
        let hex = lines.next().unwrap().strip_prefix("frame ").unwrap();
        let frame = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        out.push(Case {
            sensors: match c[1] {
                "both" => Sensors::Both,
                "geophone" => Sensors::Geophone,
                _ => Sensors::Accelerometer,
            },
            rate: c[2].parse().unwrap(),
            interval: c[3].parse().unwrap(),
            gnss: c[4] == "1",
            timestamp_ms: c[5].parse().unwrap(),
            delay_us: c[6].parse().unwrap(),
            vars,
            channels,
            frame,
        });
    }
    out
}

#[test]
fn encoder_is_byte_identical_to_the_firmware() {
    let all = cases();
    assert_eq!(all.len(), 42);
    let mut slots = [0usize; 10];
    for (k, c) in all.iter().enumerate() {
        let cfg = DeviceConfig::firmware(c.sensors, c.rate, c.interval, c.gnss);
        let delay = packet_delay_word(c.timestamp_ms, c.timestamp_ms * 1000 + c.delay_us);
        let var = c.vars.word(c.timestamp_ms, Some(delay));
        let data: Vec<&[i32]> = c.channels.iter().map(|(_, v)| v.as_slice()).collect();
        let mut got = Vec::new();
        encode_frame(&mut got, &cfg, c.timestamp_ms, var, &data).unwrap();
        assert_eq!(got, c.frame, "case {k}");
        slots[((c.timestamp_ms / 1000) % 10) as usize] += 1;
    }
    // Every variable slot, including the reserved ones, was exercised.
    assert!(slots.iter().all(|&n| n > 0), "{slots:?}");
}

#[test]
fn observer_equivalent_decoder_recovers_every_input() {
    for (k, c) in cases().iter().enumerate() {
        let f = decode_packet(&c.frame[2..c.frame.len() - 2]).unwrap();
        assert_eq!(f.timestamp_ms, c.timestamp_ms, "case {k}");
        assert_eq!(
            f.config,
            DeviceConfig::firmware(c.sensors, c.rate, c.interval, c.gnss),
            "case {k}"
        );
        assert_eq!(f.channels, c.channels, "case {k}");
    }
}
