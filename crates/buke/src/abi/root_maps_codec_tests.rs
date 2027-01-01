use super::*;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

fn sample(n: u32) -> RootMaps {
    let mut r = RootMaps::default();
    for i in 0..n {
        r.sites.insert((i % 7, i * 3), (0..(i % 5) as u16).collect());
    }
    r.globals = vec![0, 5, 9];
    r
}

#[test]
fn round_trip() {
    for n in [0, 1, 500] {
        let r = sample(n);
        let d = RootMaps::decode(&r.encode()).unwrap();
        assert_eq!(d.sites, r.sites);
        assert_eq!(d.globals, r.globals);
    }
    let e = RootMaps::default();
    let d = RootMaps::decode(&e.encode()).unwrap();
    assert!(d.sites.is_empty() && d.globals.is_empty());
}

#[test]
fn every_truncation_is_err() {
    let b = sample(20).encode();
    for i in 0..b.len() {
        assert!(RootMaps::decode(&b[..i]).is_err(), "len {i}");
    }
    let mut t = b.clone();
    t.push(0);
    assert!(RootMaps::decode(&t).is_err());
}

#[test]
fn garbage_never_panics() {
    let mut s = 0x1234_5678_9abc_def0u64;
    let good = sample(10).encode();
    for round in 0..2000usize {
        let v: Vec<u8> = (0..(round % 64))
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                s as u8
            })
            .collect();
        let _ = RootMaps::decode(&v);
        if round % 2 == 0 {
            let mut m = good.clone();
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            let i = (s as usize) % m.len();
            m[i] ^= (s >> 32) as u8 | 1;
            let _ = RootMaps::decode(&m);
        }
    }
}
