//! 종료 신호 — 실제 바이너리를 띄워 SIGTERM을 보내고, 우아한 종료(exit 0)로 내려가는지 본다.
//!
//! 컨테이너의 PID 1은 SIGTERM 기본 동작(종료)을 받지 않는다. 시험 프로세스는 PID 1이 아니므로
//! 처리기가 없으면 SIGTERM에 **신호로 죽는다**(exit code 없음) — 그래서 "exit 0"이 곧 처리기가
//! 신호를 받아 `with_graceful_shutdown` 경로로 끝났다는 증거다.
#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::Duration;

/// 종료를 기다리는 횟수 상한(100ms 간격). 우아한 종료는 보통 즉시 끝난다 — 이 상한은 멈춘 프로세스가
/// 시험을 영원히 붙잡지 않게 하려는 것이고, 바쁜 호스트를 위해 넉넉히 둔다.
const EXIT_POLLS: usize = 600;

#[test]
fn sigterm_shuts_down_gracefully() {
    let d = tempfile::tempdir().unwrap();
    let keys = d.path().join("keys.json");
    std::fs::write(&keys, r#"[{"id":"k","sha256":"00","service":"s"}]"#).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_files"))
        .env("FILES_DATA_DIR", d.path().join("data"))
        .env("FILES_KEYS_PATH", &keys)
        .env("FILES_INTERNAL_PORT", "0")
        .env("FILES_PUBLIC_PORT", "0")
        .env("RUST_LOG", "info")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    // "files listening"이 찍히면 리스너가 섰다(신호 처리기는 그보다 먼저 등록된다).
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut seen = Vec::new();
    loop {
        match lines.next() {
            Some(Ok(l)) => {
                let listening = l.contains("files listening");
                seen.push(l);
                if listening {
                    break;
                }
            }
            _ => {
                let _ = child.kill();
                panic!("기동 로그가 끝났다 — 리스닝 전에 죽었다: {seen:#?}");
            }
        }
    }
    // 남은 출력을 비워 파이프가 차서 막히지 않게 한다.
    let drain = std::thread::spawn(move || lines.map_while(Result::ok).collect::<Vec<_>>());

    let kill = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(kill.success());

    let mut status = None;
    for _ in 0..EXIT_POLLS {
        if let Some(s) = child.try_wait().unwrap() {
            status = Some(s);
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let Some(status) = status else {
        let _ = child.kill();
        panic!("SIGTERM 뒤에도 내려가지 않았다");
    };
    let rest = drain.join().unwrap();
    assert!(
        status.success(),
        "SIGTERM에 우아하게(exit 0) 내려가야 한다 — 신호로 죽었다: {status:?}"
    );
    assert!(
        rest.iter().any(|l| l.contains("shutdown signal received")),
        "종료 신호를 받았다는 로그가 있어야 한다: {rest:#?}"
    );
}
