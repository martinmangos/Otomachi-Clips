use super::*;

const SR: u32 = 48_000;

/// Interleaved stereo 440 Hz sine at half scale.
fn sine(frames: usize) -> Vec<f32> {
    (0..frames)
        .flat_map(|i| {
            let s =
                (2.0 * std::f64::consts::PI * 440.0 * i as f64 / f64::from(SR)).sin() as f32 * 0.5;
            [s, s]
        })
        .collect()
}

#[test]
fn asc_for_aac_lc_48k_stereo_is_0x1190() {
    assert_eq!(aac_lc_asc(48_000, 2).unwrap(), vec![0x11, 0x90]);
    assert_eq!(aac_lc_asc(44_100, 2).unwrap(), vec![0x12, 0x10]);
    assert!(aac_lc_asc(47_000, 2).is_err());
    assert!(aac_lc_asc(48_000, 0).is_err());
}

#[test]
fn f32_to_i16_clamps_and_scales() {
    assert_eq!(f32_to_i16(0.0), 0);
    assert_eq!(f32_to_i16(1.0), 32767);
    assert_eq!(f32_to_i16(-1.0), -32767);
    assert_eq!(f32_to_i16(3.0), 32767);
    assert_eq!(f32_to_i16(-3.0), -32767);
    assert_eq!(f32_to_i16(f32::NAN), 0);
}

#[test]
fn frame_timing_is_exact_and_frames_are_1024_samples() {
    assert_eq!(frame_duration(SR).as_nanos(), 21_333_333);
    assert_eq!(frame_pts(5, 0, SR), 5);
    // 1000 frames = 1000 * 1024 samples = 21.333... s, floored once (no drift).
    assert_eq!(frame_pts(0, 1000, SR), 21_333_333_333);
}

fn encode_one_second(enc: &mut AacEncoder) -> Vec<EncodedAudioPacket> {
    let pcm = sine(SR as usize);
    let mut packets = Vec::new();
    let block = 480usize; // 10 ms of audio per call
    for (n, chunk) in pcm.chunks(block * 2).enumerate() {
        let pts = (n as i128 * block as i128 * 1_000_000_000 / i128::from(SR)) as i64;
        packets.extend(enc.encode(chunk, pts).unwrap());
    }
    packets.extend(enc.drain().unwrap());
    packets
}

#[test]
fn one_second_sine_encodes_to_1024_sample_frames() {
    let _serial = crate::serial_media_test();
    let mut enc = AacEncoder::new(SR, 2, 160_000).expect("AAC Encoder MFT");
    assert_eq!(enc.audio_specific_config(), vec![0x11, 0x90]);
    let packets = encode_one_second(&mut enc);

    // 48000 / 1024 = 46.875 frames; the drain flushes the partial one.
    assert!(
        (46..=48).contains(&packets.len()),
        "{} frames",
        packets.len()
    );
    for (i, p) in packets.iter().enumerate() {
        assert_eq!(p.duration.as_nanos(), 21_333_333, "frame {i}");
        assert!(!p.data.is_empty(), "frame {i} is empty");
        assert!(p.data.len() < 2048, "frame {i} is {} bytes", p.data.len());
        if i > 0 {
            let step = p.pts_ns - packets[i - 1].pts_ns;
            assert!(
                (21_333_333..=21_333_334).contains(&step),
                "step {step} at {i}"
            );
        }
    }
}

#[test]
fn pcm16_input_path_produces_the_same_frame_layout() {
    let _serial = crate::serial_media_test();
    let mut enc = AacEncoder::with_input_format(SR, 2, 160_000, false).unwrap();
    assert!(!enc.uses_float_input());
    let packets = encode_one_second(&mut enc);
    assert!(
        (46..=48).contains(&packets.len()),
        "{} frames",
        packets.len()
    );
    assert!(packets.iter().all(|p| p.duration.as_nanos() == 21_333_333));
}

#[test]
fn rejects_bad_configuration_and_odd_pcm_length() {
    let _serial = crate::serial_media_test();
    assert!(AacEncoder::new(48_000, 6, 160_000).is_err());
    assert!(AacEncoder::new(4_000, 2, 160_000).is_err());
    let mut enc = AacEncoder::new(SR, 2, 160_000).unwrap();
    assert!(enc.encode(&[0.0; 3], 0).is_err());
    assert!(enc.encode(&[], 0).unwrap().is_empty());
}
