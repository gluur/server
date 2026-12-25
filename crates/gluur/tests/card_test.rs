//! The test for real boards, tried with the simulated one.

mod common;

use std::process::Command;

#[test]
fn the_video_test_passes_and_stores_a_sample() {
    let dir = common::Dir::new();
    std::fs::create_dir_all(dir.0.join("sim")).unwrap();
    let out = Command::new(common::PROGRAM)
        .args(["test-video", "2", "--board", "sim", "--state"])
        .arg(&dir.0)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && text.ends_with("result: PASS\n"),
        "{text}"
    );
    let sample = std::fs::read(dir.0.join("sample.h264")).unwrap();
    // The simulated screen hardly changes, so its pictures are small.
    let starts = sample.windows(4).filter(|w| *w == [0, 0, 0, 1]).count();
    assert!(sample.starts_with(&[0, 0, 0, 1]) && starts > 20, "{starts}");
}

#[test]
fn a_board_that_is_not_there_is_an_error() {
    let dir = common::Dir::new();
    let out = Command::new(common::PROGRAM)
        .args(["test-video", "1", "--board", "nanokvm-pcie", "--state"])
        .arg(&dir.0)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        !out.status.success() && text.contains("result: FAIL"),
        "{text}"
    );
}

#[test]
fn roles_cannot_do_what_they_should_not() {
    let dir = common::Dir::new();
    let out = Command::new(common::PROGRAM)
        .args(["test-roles", "--board", "sim", "--state"])
        .arg(&dir.0)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && text.ends_with("result: PASS\n"),
        "{text}"
    );
    assert!(
        text.contains("video cannot open /dev/mem: by the filter"),
        "{text}"
    );
}
