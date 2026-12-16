use dvbt_tx::dvbt::{modulator::Modulator, params::*, rx};

fn pkt(i: u32) -> [u8; 188] {
    let mut p = [0u8; 188];
    p[0] = 0x47;
    p[1] = 0x01;
    p[2] = 0x00;
    p[3] = 0x10 | (i % 16) as u8;
    for (j, b) in p[4..].iter_mut().enumerate() {
        *b = (i as usize * 31 + j * 7) as u8;
    }
    p
}

fn roundtrip(p: Params, n_packets: u32) {
    let mut m = Modulator::new(&p);
    let mut iq = Vec::new();
    for i in 0..n_packets {
        m.push_packet(&pkt(i), &mut iq);
    }
    let r = rx::receive(&p, &iq).unwrap();
    assert_eq!(r.rs_failures, 0, "{p:?}");
    assert_eq!(r.conv_inconsistencies, 0, "{p:?}");
    assert!(r.tps_ok_frames >= 1, "{p:?} tps frames {}", r.tps_ok_frames);
    assert!(r.packets.len() > 100);
    for (i, got) in r.packets.iter().enumerate() {
        assert_eq!(got, &pkt(i as u32), "{p:?} packet {i}");
    }
}

#[test]
fn loopback_all_modes() {
    for mode in [Mode::K2, Mode::K8] {
        for c in [Constellation::Qpsk, Constellation::Qam16, Constellation::Qam64] {
            for cr in [CodeRate::R1_2, CodeRate::R2_3, CodeRate::R3_4, CodeRate::R5_6, CodeRate::R7_8] {
                let p = Params { mode, constellation: c, code_rate: cr, guard: Guard::G1_8, ..Default::default() };
                // enough packets for > 1 frame (68 symbols)
                let per_sym = p.ts_bitrate() * p.symbol_len() as f64 / p.sample_rate() / 1504.0;
                roundtrip(p, (per_sym * 140.0) as u32 + 20);
            }
        }
    }
}
