//! Checks the Annex B splitter against a real x264 stream, not only against
//! hand-built NAL units. The fixture is one second of 320x240 SMPTE bars,
//! encoded by `scripts/make-test-video.sh` with `tune=zerolatency`, no B-frames
//! and a key frame every 15 frames.
//!
//! The point of these tests is the contract Media Foundation cares about: one
//! sample per access unit, start codes intact, nothing lost or duplicated.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use client_windows::annexb::split_access_units;

const FIXTURE: &[u8] = include_bytes!("fixtures/tiny-320x240.h264");

fn starts_with_start_code(data: &[u8]) -> bool {
    data.starts_with(&[0, 0, 0, 1]) || data.starts_with(&[0, 0, 1])
}

#[test]
fn splits_a_real_stream_into_one_unit_per_frame() {
    let units = split_access_units(FIXTURE).expect("fixture must split");
    assert_eq!(units.len(), 30, "one second at 30 fps is 30 access units");
    assert_eq!(
        units.iter().filter(|unit| unit.keyframe).count(),
        2,
        "key-int-max=15 gives I frames at 0 and 15"
    );
    assert!(
        units[0].keyframe,
        "the first unit must be decodable on its own"
    );
    assert!(!units[1].keyframe);
}

#[test]
fn splitting_is_lossless() {
    let units = split_access_units(FIXTURE).expect("fixture must split");
    let joined: Vec<u8> = units.iter().flat_map(|unit| unit.data.clone()).collect();
    assert_eq!(
        joined, FIXTURE,
        "concatenating the access units must reproduce the file byte for byte"
    );
}

#[test]
fn every_unit_starts_with_a_start_code() {
    let units = split_access_units(FIXTURE).expect("fixture must split");
    for (index, unit) in units.iter().enumerate() {
        assert!(
            starts_with_start_code(&unit.data),
            "unit {index} does not start with a start code"
        );
        assert!(!unit.is_empty(), "unit {index} is empty");
    }
}

#[test]
fn units_are_plausible_frame_sizes() {
    let units = split_access_units(FIXTURE).expect("fixture must split");
    // A key frame of SMPTE bars carries more data than a P frame of the same
    // static image, but nothing here can be a whole second of video.
    let keyframe = &units[0];
    let total: usize = units.iter().map(|unit| unit.len()).sum();
    assert!(!keyframe.is_empty());
    assert!(keyframe.len() < total);
    assert!(
        units.iter().all(|unit| unit.len() < FIXTURE.len()),
        "no single access unit can contain the whole stream"
    );
}
