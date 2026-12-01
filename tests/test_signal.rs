//! The test signal must be the same integer sequence on every platform.
//! `tests/data/test_signal_golden.txt` comes from an independent Python
//! implementation (`tools/test_signal.py`); CI runs this test on x86-64
//! Linux, AArch64 Linux and Apple silicon.

use anyshake_spsc_bridge::explorer::{SampleType, TestSignal};

fn fnv1a(v: &[i32]) -> u64 {
    let mut h = 0xCBF2_9CE4_8422_2325u64;
    for x in v {
        for b in x.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
    h
}

#[test]
fn rust_matches_the_independent_python_implementation() {
    let text = include_str!("data/test_signal_golden.txt");
    let mut cases = 0;
    let mut events = 0;
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split(' ').collect();
        let seed: u64 = f[0].parse().unwrap();
        let rate: u32 = f[1].parse().unwrap();
        let channel: usize = f[2].parse().unwrap();
        let t = if f[3] == "int32" {
            SampleType::Int32
        } else {
            SampleType::Int16
        };
        let n0: i64 = f[4].parse().unwrap();
        let mut v = vec![0i32; 4096];
        TestSignal::new(seed, rate).fill(channel, t, n0, &mut v);
        let head: Vec<i32> = f[6..9].iter().map(|x| x.parse().unwrap()).collect();
        assert_eq!(&v[..3], head.as_slice(), "{line}");
        assert_eq!(fnv1a(&v), f[5].parse::<u64>().unwrap(), "{line}");
        // Count cases whose window contains an event start (n % (60 fs) == 0).
        let period = 60 * i64::from(rate);
        events += usize::from((n0..n0 + 4096).any(|n| n.rem_euclid(period) == 0));
        cases += 1;
    }
    assert_eq!(cases, 144);
    assert!(events >= 72, "event starts are exercised ({events})");
}
