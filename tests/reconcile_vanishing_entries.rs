//! **W13 — 통합 증인 (Phase E / T).** `tests/`의 독립 바이너리 · **프로덕션 공개 API만** 쓴다.
//!
//! > ⚠ **Phase G(W13-G)는 여기 없다.** 무덤 복구는 **결정적 훅 park**(`pre_recover_grave`)로만 신뢰성
//! > 있게 조율되는데, 훅을 심는 `Store::with_hooks`가 `#[cfg(test)]` = **crate-private**이라 통합
//! > 바이너리에서는 닿지 못한다. 그래서 W13-G는 **lib 테스트**
//! > (`src/store/pins/tests/recover_graves_production_seam.rs::phase_g_recover_graves_survives_vanishing_graves`)로
//! > 옮겼다 — 동시성 랑데부(busy-spin)를 훅 park로 대체해 green.sha의 5/5 RED(하이젠버그)를 없앤다.
//!
//! ## W13-0. 왜 `tests/`여야 하는가 — **`cfg(test)` 없이 lib를 링크한다**
//!
//! 이 바이너리는 **프로덕션 빌드의 lib**를 링크한다(`cfg!(test) == false`) ⇒ **모든 조건부 뮤턴트의
//! *프로덕션 팔*을 탄다**:
//! * `if cfg!(test) { 올바름 } else { legacy }` (**M19** — `Err(e) if e.kind()==NotFound && cfg!(test)`)
//! * **훅-존재 가드** — `with_hooks`가 `#[cfg(test)]`이므로 **여기서는 훅을 심을 수 없다**
//!   ⇒ 훅이 있을 때만 옳게 도는 구현은 여기서 **legacy 팔**로 떨어진다
//! * `#[path]`/`include!`/스캔 밖 파일 — **컴파일된 산출물의 행동**을 보므로 미끼가 무의미하다
//!
//! **남는 편향 술어는 정확히 하나**(`cfg!(debug_assertions)`/프로파일/env) ⇒ **보상 통제 = `--release`
//! 실행**(B-1 · acceptance의 `--release` 두 줄).
//!
//! ## W13-2. 랑데부 — 훅 없이 "스냅샷 이후"를 만든다
//!
//! 프로덕션이 **스스로 만드는 온디스크 관측치**를 신호로 쓴다:
//! * `.corrupt/<name>` 등장 ⇒ **엔트리 루프가 이미 돌고 있다**
//! * `.gc-grave-*` 개수 감소 ⇒ **복구 루프가 돌고 있다**
//!
//! **절차**: 카나리아·victim을 **spawn 전에** 심고 → 패스 spawn → 관측치까지 유계 busy-spin →
//! **아직 디스크에 있는 victim을 지운다** → join → `Ok(stats)` + **사후-디스크 항등식** +
//! **전수 `assert_eq!`** + **자기검증 하한(`MIN_STEPS_*`)**.
//!
//! > ⚠⚠ **회계는 *우리 `remove_file`의 반환값*이 아니라 *패스 종료 후 디스크 상태*로 한다**
//! > (실측이 강제했다 — 초안대로 짠 Phase E는 `--release`에서 **~6% RED**였다: 우리의 `unlink`와
//! > 패스의 격리 `rename`이 **둘 다 성공할 수 있다**). **예외는 unlink vs unlink 짝**(Phase T)뿐이며
//! > 거기서는 **정확히 하나만 성공**하므로 반환값을 그대로 써도 된다.
//!
//! > ⚠⚠ **readdir 순서를 가정하지 않는다.** 신호는 "패스가 **우리가 심은 항목 중 아무것이나** 처음 만졌다"이다
//! > — E는 비트로트 하나가 격리되면(카나리아든 victim이든), T는 그것 **또는** 만료 temp 하나가 지워지면.
//! > 어느 항목이 먼저 오든(삽입 순서든 해시 순서든) 신호가 뜨고, 그 뒤 아직 남은 victim을 지운다.
//! > 남는 의존은 **타이밍**뿐이다(신호와 우리의 unlink 사이에 패스가 남은 victim을 몇 개 먼저 처리하느냐).
//! > 그래서 **`MIN_STEPS_*`가 반드시 함께 있어야 한다** — 창을 못 밟으면 **RED로 소리친다**.
//!
//! ## W13-3. 결정성
//!
//! `Err`를 볼 수 있는 `?`는 전수 **양성**이다: `try_exists(.objects)`(지우지 않는다) ·
//! `read_dir`/`next_entry`(항목 변경은 getdents 에러가 아니다) · `collect_referenced`(**포인터 0개**
//! ⇒ **F-31 도달 불가** ⇒ W13의 GREEN은 **FS 무관**) · `mkdir_p_durable`/`fsync_dir`/`write_atomic`
//! (`.corrupt`/`.objects`를 지우지 않는다) · **루프-후 가드**(`.objects`가 **살아 있다** ⇒ `Ok(dir)`) ·
//! `try_exists(blob_path)`(부재 = `Ok(false)`) · **소멸 항목**(= 정확히 픽스가 흡수하는 것).
//!
//! **가드의 영향: 없다.** 세 페이즈는 **`.objects`를 지우지 않는다**(항목만 지운다) ⇒ 가드는
//! `metadata` = `Ok(dir)`를 보고 **통과**한다.

use files::layout::Layout;
use files::store::reconcile::{self, ReconcileStats};

mod common;
use common::{f14_store, hex_sha};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

const SETTLE: Duration = Duration::from_secs(30);
/// 아무것도 만료시키지 않는 grace(Phase E/G).
const KEEP: Duration = Duration::from_secs(3600);
/// 랑데부 예산 — 넘으면 **창을 못 밟았다**는 뜻이고, `MIN_STEPS_*`가 그것을 RED로 만든다.
const SPIN_BUDGET: Duration = Duration::from_secs(10);

/// 이름 = `sha(seed)` · 내용 = **다른 바이트** ⇒ **비트로트** ⇒ 격리 대상(`.corrupt/<sha>` 등장).
fn plant_rotten(l: &Layout, seed: &[u8], bytes: &[u8]) -> String {
    let sha = hex_sha(seed);
    std::fs::write(l.blob_path(&sha), bytes).unwrap();
    sha
}

/// `.corrupt`에 무엇이든 나타나거나 `temps` 중 하나가 사라질 때까지 유계 대기 = **패스가 우리 항목을
/// 만지기 시작했다**. 어느 쪽이 먼저든 신호가 되므로 readdir 순서에 기대지 않는다.
async fn spin_until_pass_touches(l: &Layout, temps: &[std::path::PathBuf]) {
    let deadline = Instant::now() + SPIN_BUDGET;
    while Instant::now() < deadline {
        let quarantined = std::fs::read_dir(l.corrupt_dir())
            .map(|rd| rd.count() > 0)
            .unwrap_or(false);
        if quarantined || temps.iter().any(|t| !exists(t)) {
            return;
        }
        tokio::task::yield_now().await;
    }
}

/// `.corrupt`에 무엇이든 나타날 때까지 유계 대기 = **엔트리 루프가 돌고 있다**.
async fn spin_until_entry_loop_running(l: &Layout) {
    let deadline = Instant::now() + SPIN_BUDGET;
    while Instant::now() < deadline {
        if std::fs::read_dir(l.corrupt_dir())
            .map(|rd| rd.count() > 0)
            .unwrap_or(false)
        {
            return;
        }
        tokio::task::yield_now().await;
    }
}

fn exists(p: &Path) -> bool {
    std::fs::exists(p).unwrap_or(false)
}

// ══════════════════════════════════════════════════════════════════════════════════════════
//  **Phase E — 엔트리 루프.** 스냅샷 이후 blob·temp가 사라져도 패스는 완주한다.
// ══════════════════════════════════════════════════════════════════════════════════════════

/// **W13-E.** `BALLAST` 48 × 256 KiB(루프를 늘려 창을 연다) · `CANARY` 4(비트로트 = **루프 진입 신호**) ·
/// `VICTIM_BLOB` 16(비트로트) · `VICTIM_TEMP` 8 · `ROUNDS_E` 6 · **포인터 0개**.
///
/// **항등식**: `quarantined == CANARY + (VICTIM_BLOB − ‖escaped‖)` where
/// `escaped = { v ∈ VICTIM_BLOB : .corrupt/v **부재** }`.
/// ⚠ **우리 `unlink`의 반환값을 쓰지 않는다** — 우리의 unlink와 패스의 격리 `rename`은 **둘 다 성공할
/// 수 있다**(실측: `--release`에서 ~6% RED였다). **사후 디스크 상태만이 날조 불가능한 회계다.**
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn phase_e_entry_loop_survives_vanishing_entries() {
    const BALLAST: usize = 48;
    const BALLAST_BYTES: usize = 256 * 1024;
    const CANARY: usize = 4;
    const VICTIM_BLOB: usize = 16;
    const VICTIM_TEMP: usize = 8;
    const ROUNDS_E: usize = 6;
    const MIN_STEPS_E: usize = 6;

    let mut stepped_total = 0usize;

    for round in 0..ROUNDS_E {
        let (_d, s, l) = f14_store();

        // 순서는 가정하지 않는다 — victim도 비트로트라 먼저 처리되면 그것이 랑데부 신호가 된다.
        let mut canaries = Vec::new();
        for i in 0..CANARY {
            canaries.push(plant_rotten(
                &l,
                format!("e-canary-{round}-{i}").as_bytes(),
                format!("e-rot-{i}").as_bytes(),
            ));
        }
        // ballast — **내용 정합**(격리되지 않는다) · 크다(루프를 늦춘다 ⇒ 창이 넓어진다).
        // ⚠ 이름은 반드시 **내용의 sha**여야 한다 — 아니면 비트로트로 격리되어 무대가 오염된다.
        let mut ballast = Vec::new();
        for i in 0..BALLAST {
            let mut body = format!("e-ballast-{round}-{i}").into_bytes();
            body.resize(BALLAST_BYTES, b'.');
            let sha = hex_sha(&body);
            std::fs::write(l.blob_path(&sha), &body).unwrap();
            ballast.push(sha);
        }
        let mut victims = Vec::new();
        for i in 0..VICTIM_BLOB {
            victims.push(plant_rotten(
                &l,
                format!("e-victim-{round}-{i}").as_bytes(),
                format!("e-rot-v-{i}").as_bytes(),
            ));
        }
        let mut victim_temps = Vec::new();
        for i in 0..VICTIM_TEMP {
            let p = l.temp_blob_path(&format!("e-temp-{round}-{i}"));
            std::fs::write(&p, b"in flight").unwrap();
            victim_temps.push(p);
        }

        // ── spawn → 랑데부 → 소멸 ─────────────────────────────────────────────────────────
        let s2 = s.clone();
        let pass = tokio::spawn(async move { reconcile::run_once(&s2, KEEP, SETTLE).await });

        spin_until_entry_loop_running(&l).await;
        for v in &victims {
            let _ = std::fs::remove_file(l.blob_path(v)); // 아직 있으면 지운다(= 동시 rename이 하는 일)
        }
        for t in &victim_temps {
            let _ = std::fs::remove_file(t); // Temp 분기의 `metadata()` 창
        }

        let stats = pass
            .await
            .expect("패스 태스크는 패닉하지 않는다")
            .expect("PASS ABORTED — 스냅샷 이후 사라진 항목이 패스를 중단시켰다(Phase E)");

        // ── 사후-디스크 회계(날조 0) ──────────────────────────────────────────────────────
        let escaped = victims
            .iter()
            .filter(|v| !exists(&l.corrupt_dir().join(v)))
            .count();
        stepped_total += escaped;

        // 카나리아는 **항상** 격리된다(루프 진입 신호 그 자체)
        for c in &canaries {
            assert!(
                exists(&l.corrupt_dir().join(c)),
                "카나리아가 격리되지 않았다 — 랑데부 신호가 깨졌다. round={round}"
            );
        }
        // ballast는 전부 살아남아 **최초 관측** tombstone을 얻는다
        for b in &ballast {
            assert!(exists(&l.blob_path(b)), "ballast는 건드리지 않는다");
        }
        // ★ 전수 `assert_eq!` — `ReconcileStats`에 필드가 늘면 여기서 깨진다(P10)
        assert_eq!(
            stats,
            ReconcileStats {
                referenced: 0, // 커밋 포인터 **0개** ⇒ 구조적
                gc_deleted: 0, // grace 1h · 최초 관측 ⇒ 회수 없음
                gc_pending: BALLAST,
                temps_deleted: 0, // temp는 grace 이내였고, 게다가 **사라졌다**
                quarantined: CANARY + (VICTIM_BLOB - escaped),
            },
            "Phase E 항등식: 격리 = 카나리아 + (소멸하지 않은 victim). round={round} escaped={escaped}"
        );
        // 원장이 **파싱된다** = 루프가 끝까지 돌고 `write_atomic`에 도달했다
        let raw = std::fs::read(l.gc_pending_path()).expect(".gc-pending.json은 발행된다");
        let pending: std::collections::HashMap<String, u64> =
            serde_json::from_slice(&raw).expect("유효한 JSON");
        assert_eq!(pending.len(), BALLAST, "원장에는 ballast만 남는다");
    }

    // ★ **자기검증 하한** — 창을 못 밟았으면 이 증인은 아무것도 증명하지 않는다. **조용히 넘어가지 않는다.**
    assert!(
        stepped_total >= MIN_STEPS_E,
        "Phase E가 소멸 창을 충분히 밟지 못했다(stepped={stepped_total} < {MIN_STEPS_E}) — \
         랑데부가 깨졌다는 뜻이다(심는 순서? readdir 순서?). 초록으로 넘기지 않는다"
    );
}

// ══════════════════════════════════════════════════════════════════════════════════════════
//  **Phase T — temp 삭제.** `temps_deleted`는 **우리가 지운 것**만 센다(`Mut-Count` 킬).
// ══════════════════════════════════════════════════════════════════════════════════════════

/// **W13-T.** `gc_grace = 0` · **CANARY(4) ≺ BALLAST_T(32) ≺ TEMPS(16)** · `ROUNDS_T = 3` ·
/// **벽시계 슬립 0**(mtime **백데이트**).
///
/// **항등식**: `temps_deleted == TEMPS − stepped_t`.
/// ⚠ 여기서만 **우리 unlink의 반환값**을 회계에 쓴다 — 이 짝은 **unlink vs unlink**이므로 **정확히
/// 하나만 성공한다**(Phase E의 unlink-vs-rename과 다르다). ⇒ `stepped_t`는 **독립 관측치**이고
/// 항등식은 **동어반복이 아니다**: 사라진 temp까지 세는 뮤턴트(**Mut-Count**)는
/// `temps_deleted == TEMPS`를 보고해 **RED**가 된다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn phase_t_temp_deletion_counts_only_what_we_deleted() {
    const CANARY: usize = 4;
    const BALLAST_T: usize = 32;
    const BALLAST_BYTES: usize = 256 * 1024;
    const TEMPS: usize = 16;
    const ROUNDS_T: usize = 3;
    const MIN_STEPS_T: usize = 1;

    /// `gc_grace = 0`에서 만료시키려면 `age.as_secs() > 0`이라야 한다 ⇒ mtime을 **과거로 민다**
    /// (벽시계 슬립 0 — `std::fs::File::set_times`는 **일반 파일**에 쓸 수 있다).
    fn backdate(p: &Path) {
        let f = std::fs::File::options().write(true).open(p).unwrap();
        let past = SystemTime::now() - Duration::from_secs(3600);
        f.set_times(std::fs::FileTimes::new().set_modified(past))
            .unwrap();
    }

    let mut stepped_total = 0usize;

    for round in 0..ROUNDS_T {
        let (_d, s, l) = f14_store();

        // 순서는 가정하지 않는다 — 신호는 카나리아 격리 **또는** temp 삭제 중 먼저 오는 것이다.
        let mut canaries = Vec::new();
        for i in 0..CANARY {
            canaries.push(plant_rotten(
                &l,
                format!("t-canary-{round}-{i}").as_bytes(),
                format!("t-rot-{i}").as_bytes(),
            ));
        }
        let mut ballast = Vec::new();
        for i in 0..BALLAST_T {
            let mut body = format!("t-ballast-{round}-{i}").into_bytes();
            body.resize(BALLAST_BYTES, b'.');
            let sha = hex_sha(&body);
            std::fs::write(l.blob_path(&sha), &body).unwrap(); // 내용 **정합**
            ballast.push(sha);
        }
        let mut temps = Vec::new();
        for i in 0..TEMPS {
            let p = l.temp_blob_path(&format!("t-temp-{round}-{i}"));
            std::fs::write(&p, b"stale in-flight").unwrap();
            backdate(&p); // ★ **만료된 temp** — 패스가 지울 대상이다
            temps.push(p);
        }

        // ── spawn → 랑데부 → 소멸 ─────────────────────────────────────────────────────────
        let s2 = s.clone();
        let pass =
            tokio::spawn(async move { reconcile::run_once(&s2, Duration::ZERO, SETTLE).await });

        spin_until_pass_touches(&l, &temps).await;

        // ★ **unlink vs unlink** — 정확히 하나만 성공한다 ⇒ 반환값이 곧 독립 관측치다.
        let mut stepped_t = 0usize;
        for t in &temps {
            if std::fs::remove_file(t).is_ok() {
                stepped_t += 1; // **우리가** 지웠다 ⇒ 패스는 그것을 세면 안 된다
            }
        }
        stepped_total += stepped_t;

        let stats = pass
            .await
            .expect("패스 태스크는 패닉하지 않는다")
            .expect("PASS ABORTED — 스냅샷 이후 사라진 temp가 패스를 중단시켰다(Phase T)");

        for t in &temps {
            assert!(!exists(t), "temp는 어느 쪽이든 사라진다");
        }
        for c in &canaries {
            assert!(exists(&l.corrupt_dir().join(c)), "카나리아는 격리된다");
        }
        // ★ 전수 `assert_eq!` — **`Mut-Count`의 킬 지점**
        assert_eq!(
            stats,
            ReconcileStats {
                referenced: 0,
                gc_deleted: 0,
                gc_pending: BALLAST_T,
                temps_deleted: TEMPS - stepped_t, // ★ **우리가 지운 것은 세지 않는다**
                quarantined: CANARY,
            },
            "Phase T 항등식: temps_deleted = TEMPS − (우리가 지운 수). round={round} stepped_t={stepped_t}"
        );
    }

    // ★ 자기검증 하한 — 창을 못 밟았으면 `Mut-Count`를 죽이지 못한다.
    assert!(
        stepped_total >= MIN_STEPS_T,
        "Phase T가 temp 소멸 창을 한 번도 밟지 못했다(stepped={stepped_total}) ⇒ \
         `temps_deleted == TEMPS`인 뮤턴트와 구별되지 않는다. 초록으로 넘기지 않는다"
    );
}
