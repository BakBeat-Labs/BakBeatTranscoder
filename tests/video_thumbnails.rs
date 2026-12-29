mod common;

use std::fs;
use std::path::Path;

use common::Toolchain;
use serde_json::Value;

fn thumbnail(tools: &Toolchain, root: &Path, name: &str, style: &str, extra: &[&str]) -> Value {
    let output = tools
        .bbt()
        .current_dir(root)
        .args(["--json", "thumbnail", "clip.mp4", name, "--style", style])
        .args(extra)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn existing_video_thumbnail_policies_render_real_images() {
    let Some(tools) = Toolchain::media() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut frames = vec![0; 4 * 64 * 48 * 3];
    frames.extend(vec![220; 16 * 64 * 48 * 3]);
    fs::write(root.join("frames.rgb"), frames).unwrap();
    let fixture = std::process::Command::new(&tools.ffmpeg)
        .current_dir(root)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-s",
            "64x48",
            "-r",
            "10",
            "-i",
            "frames.rgb",
            "-c:v",
            "mpeg4",
            "clip.mp4",
        ])
        .output()
        .unwrap();
    assert!(
        fixture.status.success(),
        "{}",
        String::from_utf8_lossy(&fixture.stderr)
    );

    for (style, bounds, size) in [
        (
            "sync-crop",
            ["--width", "160", "--height", "120"],
            (160, 120),
        ),
        ("sync-fit", ["--width", "32", "--height", "32"], (32, 24)),
    ] {
        let name = format!("{style}.jpg");
        let reply = thumbnail(&tools, root, &name, style, &bounds);
        assert_eq!(reply["timestamp_milliseconds"], 500);
        assert_eq!(reply["mime_type"], "image/jpeg");
        assert_eq!(
            reply["byte_count"],
            fs::metadata(root.join(&name)).unwrap().len()
        );
        assert_dimensions(&tools, root, &name, size);
    }
    let cover = thumbnail(
        &tools,
        root,
        "library.jpg",
        "library-cover",
        &["--duration-milliseconds", "2000"],
    );
    assert_eq!(cover["timestamp_milliseconds"], 500);
    assert_eq!(cover["mime_type"], "image/jpeg");
    assert_dimensions(&tools, root, "library.jpg", (64, 48));

    let extract = tools
        .bbt()
        .current_dir(root)
        .args([
            "--json",
            "extract-artwork",
            "clip.mp4",
            "cover.jpg",
            "--allow-missing",
        ])
        .output()
        .unwrap();
    assert!(
        extract.status.success(),
        "{}",
        String::from_utf8_lossy(&extract.stderr)
    );
    let value: Value = serde_json::from_slice(&extract.stdout).unwrap();
    assert_eq!(value["status"], "missing");
    assert!(!root.join("cover.jpg").exists());

    let tagged = std::process::Command::new(&tools.ffmpeg)
        .current_dir(root)
        .args([
            "-v",
            "error",
            "-i",
            "clip.mp4",
            "-i",
            "library.jpg",
            "-map",
            "0:v:0",
            "-map",
            "1:v:0",
            "-c",
            "copy",
            "-disposition:v:1",
            "attached_pic",
            "tagged.mp4",
        ])
        .output()
        .unwrap();
    assert!(
        tagged.status.success(),
        "{}",
        String::from_utf8_lossy(&tagged.stderr)
    );
    let extract = tools
        .bbt()
        .current_dir(root)
        .args([
            "--json",
            "extract-artwork",
            "tagged.mp4",
            "cover.jpg",
            "--allow-missing",
        ])
        .output()
        .unwrap();
    assert!(
        extract.status.success(),
        "{}",
        String::from_utf8_lossy(&extract.stderr)
    );
    let value: Value = serde_json::from_slice(&extract.stdout).unwrap();
    assert_eq!(value["status"], "written");
    assert_eq!(
        fs::read(root.join("cover.jpg")).unwrap(),
        fs::read(root.join("library.jpg")).unwrap()
    );
}

fn assert_dimensions(tools: &Toolchain, root: &Path, name: &str, (width, height): (u32, u32)) {
    let output = std::process::Command::new(&tools.ffprobe)
        .current_dir(root)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "json",
            name,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["streams"][0]["width"], width);
    assert_eq!(result["streams"][0]["height"], height);
}
