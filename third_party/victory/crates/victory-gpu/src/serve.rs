//! (itspeed #423) `VICTORY_SERVE_DIR=<dir>`: requests to a game that keeps running, from
//! `dev.py serve` (`tools/dev_serve.py`), so a job asks for a spot, a switch, a picture and a
//! measured window without a launch of its own.
//!
//! A thread looks into the folder every [`POLL`] for `<id>.req` files (written whole, then
//! renamed into place) and takes them in name order. Each line of a request is one command:
//!
//! - `set VICTORY_NAME=<value>`: a Live setting changed now ([`victory_core::settings::set`]);
//!   anything not Live is refused (it needs a launch of its own), as the settings schedule does.
//! - `script <trainer script>`: steps added to the running trainer script
//!   ([`crate::modmenu::script::push`]), their `@` times counted from when the game thread takes
//!   them in; the game needs `VICTORY_TRAINER_SCRIPT` set for the script to run at all.
//! - `snap`: one picture at the next present, into the timed snaps' folder ([`crate::snap::request`];
//!   needs `VICTORY_SNAP_EVERY_S`).
//! - `mark <text>`: only the log line, for `dev.py` to cut a measured window at.
//! - `drive <plan>`: (gpudflip #503, `VICTORY_SERVE_PAD=1`) the trainer window's
//!   `VICTORY_MENU_V2_DRIVE` walk starts again now with this plan, its times counted from when the
//!   window takes it in ([`crate::menu::v2_drive::request`]); an empty plan stops it.
//! - `pad <script>`: (gpudflip #503, `VICTORY_SERVE_PAD=1`, live; refused while off) the pad script
//!   (`VICTORY_PAD_SCRIPT` syntax) starts again now with these spans, their times counted from
//!   when the input thread takes it in ([`take_pad`]); an empty script stops it. Lets `dev.py`
//!   run requests with pad timelines one after another in one launch.
//! - `exit`: the title ends cleanly, as a trainer script's `exit` step does.
//! - `console <line>`: one line of the live console ([`crate::live_console`], `dev.py live`),
//!   answered in the `.out` (its lines after `ok (`).
//!
//! With `VICTORY_SERVE_STOP_ON_REFUSAL=1` (Live, read at each failed line) the first line that fails
//! ends the request: every later line, its `script` too, is not run and is answered
//! `serve: request <id> <command> skipped (<the failed line>)`. Without it a refused `set` still
//! let the request's script run, and its steps moved the player during the requests after it
//! (itspeed #423: 58 refused requests on 2026-11-30 queued 75 steps).
//!
//! Each command is logged as `serve: request <id> <command> ok|failed (<why>)`, then
//! `serve: request <id> done`, and the same lines are written to `<id>.out` (whole, then renamed)
//! before the `.req` is removed. Scripts, snaps and the measurement finish later: `dev.py` reads
//! the trainer's and the snaps' own log lines for those.

use std::path::{Path, PathBuf};
use std::time::Duration;

const POLL: Duration = Duration::from_millis(200);

static STOP_ON_REFUSAL: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_SERVE_STOP_ON_REFUSAL");

fn stop_on_refusal() -> bool {
    STOP_ON_REFUSAL.get_bool()
}

/// One command of a request.
#[derive(Debug, PartialEq)]
enum Command {
    Set(String),
    Script(String),
    Snap,
    Mark(String),
    Drive(String),
    Pad(String),
    Exit,
    Console(String),
}

/// A `pad` command's script waiting for the input thread (victory-hle `pad_script`).
static PAD: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The script of the last `pad` command not taken yet, if any.
pub fn take_pad() -> Option<String> {
    PAD.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
}

fn pad_on() -> bool {
    static ON: victory_core::settings::Live =
        victory_core::settings::Live::flag("VICTORY_SERVE_PAD");
    ON.get_bool()
}

fn command(line: &str) -> Result<Command, String> {
    let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
    let rest = rest.trim();
    match word {
        "set" => {
            victory_core::settings::schedule::parse(&format!("at 0s set {rest}"))
                .map_err(|e| e.join("; "))?;
            Ok(Command::Set(rest.to_string()))
        }
        "script" => {
            crate::modmenu::script::parse(rest)?;
            Ok(Command::Script(rest.to_string()))
        }
        "snap" if rest.is_empty() => Ok(Command::Snap),
        "mark" => Ok(Command::Mark(rest.to_string())),
        "drive" => Ok(Command::Drive(rest.to_string())),
        "pad" => Ok(Command::Pad(rest.to_string())),
        "exit" if rest.is_empty() => Ok(Command::Exit),
        "console" if !rest.is_empty() => Ok(Command::Console(rest.to_string())),
        _ => Err(format!("{line:?} is not set, script, snap, mark, pad, exit or console")),
    }
}

fn run_one(c: &Command) -> Result<String, String> {
    match c {
        Command::Set(change) => {
            let (name, value) = change.split_once('=').unwrap_or((change, ""));
            victory_core::settings::set(name.trim(), value.trim())
                .map(|a| format!("{a:?}"))
                .map_err(|e| e.to_string())
        }
        Command::Script(text) => {
            crate::modmenu::script::push(text).map(|n| format!("{n} steps queued"))
        }
        Command::Snap => crate::snap::request().map(|()| "at the next present".into()),
        Command::Mark(text) => {
            crate::live_console::mark(text);
            Ok(String::new())
        }
        Command::Console(line) => crate::live_console::run(line),
        Command::Pad(text) => {
            if !pad_on() {
                return Err("VICTORY_SERVE_PAD is off".into());
            }
            *PAD.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(text.clone());
            Ok("pad script starts again at the next input poll".into())
        }
        Command::Drive(plan) => {
            if !pad_on() {
                return Err("VICTORY_SERVE_PAD is off".into());
            }
            crate::menu::v2_drive::request(plan)
                .map(|n| format!("{n} drive steps start again when the trainer window ticks"))
        }
        Command::Exit => {
            crate::modmenu::script::request_exit();
            Ok("ending the title".into())
        }
    }
}

/// The request's result lines, each command run in order; a wrong line fails alone, or, when
/// `stop` says so at that failure, ends the request (the lines after it are skipped, not run).
fn answer(
    id: &str,
    text: &str,
    run: &mut dyn FnMut(&Command) -> Result<String, String>,
    stop: &dyn Fn() -> bool,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut stopped: Option<String> = None;
    for line in text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        if let Some(first) = &stopped {
            out.push(format!(
                "serve: request {id} {line} skipped (after {first} failed)"
            ));
            continue;
        }
        let r = command(line).and_then(|c| run(&c));
        out.push(match r {
            Ok(why) if why.is_empty() => format!("serve: request {id} {line} ok"),
            Ok(why) => format!("serve: request {id} {line} ok ({why})"),
            Err(why) => {
                if stop() {
                    stopped = Some(line.to_string());
                }
                format!("serve: request {id} {line} failed ({why})")
            }
        });
    }
    out.push(format!("serve: request {id} done"));
    out
}

/// [`answer`] for a request file's bytes: one that is not UTF-8 runs
/// nothing and is answered as failed, so it is not read again forever.
fn answer_bytes(
    id: &str,
    bytes: Vec<u8>,
    run: &mut dyn FnMut(&Command) -> Result<String, String>,
    stop: &dyn Fn() -> bool,
) -> Vec<String> {
    match String::from_utf8(bytes) {
        Ok(text) => answer(id, &text, run, stop),
        Err(e) => vec![
            format!(
                "serve: request {id} read failed (not UTF-8 at byte {}; nothing run)",
                e.utf8_error().valid_up_to()
            ),
            format!("serve: request {id} done"),
        ],
    }
}

fn take(dir: &Path) -> Vec<PathBuf> {
    let mut reqs: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "req"))
                .collect()
        })
        .unwrap_or_default();
    reqs.sort();
    reqs
}

fn serve(dir: PathBuf) {
    loop {
        for req in take(&dir) {
            let id = req
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let bytes = match std::fs::read(&req) {
                Ok(b) => b,
                Err(_) => continue,
            };
            let lines = answer_bytes(&id, bytes, &mut run_one, &stop_on_refusal);
            for l in &lines {
                tracing::info!("{l}");
            }
            let tmp = dir.join(format!("{id}.out.tmp"));
            let written = std::fs::write(&tmp, lines.join("\n") + "\n")
                .and_then(|()| std::fs::rename(&tmp, dir.join(format!("{id}.out"))));
            if let Err(e) = written.and_then(|()| std::fs::remove_file(&req)) {
                tracing::warn!("serve: request {id}: answer not written ({e}); requests stop");
                return;
            }
        }
        std::thread::sleep(POLL);
    }
}

/// Starts the request thread once, with `VICTORY_SERVE_DIR` set; cheap after the first call.
pub fn start() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let Some(dir) = std::env::var_os("VICTORY_SERVE_DIR").filter(|v| !v.is_empty()) else {
            return;
        };
        let dir = PathBuf::from(dir);
        tracing::info!(dir = %dir.display(), "serve: taking requests (VICTORY_SERVE_DIR)");
        if let Err(e) = std::thread::Builder::new()
            .name("victory serve".into())
            .spawn(move || serve(dir))
        {
            tracing::error!("serve: thread not started: {e}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_parse_and_wrong_ones_are_refused() {
        assert_eq!(command("snap"), Ok(Command::Snap));
        assert_eq!(command("exit"), Ok(Command::Exit));
        assert_eq!(
            command("pad A@1+2;LY=-1@0+1"),
            Ok(Command::Pad("A@1+2;LY=-1@0+1".into()))
        );
        assert_eq!(command("pad"), Ok(Command::Pad(String::new())));
        assert_eq!(
            run_one(&Command::Pad("A@1+2".into())),
            Err("VICTORY_SERVE_PAD is off".into()),
            "off by default: nothing reaches the input thread"
        );
        assert_eq!(take_pad(), None);
        assert_eq!(command("drive 1:open"), Ok(Command::Drive("1:open".into())));
        assert_eq!(
            run_one(&Command::Drive("1:open".into())),
            Err("VICTORY_SERVE_PAD is off".into())
        );
        assert_eq!(command("mark begin 3"), Ok(Command::Mark("begin 3".into())));
        assert_eq!(command("console peek image 16"), Ok(Command::Console("peek image 16".into())));
        assert!(command("console").is_err());
        assert_eq!(
            command("script teleport=1,2,3@2;state@5"),
            Ok(Command::Script("teleport=1,2,3@2;state@5".into()))
        );
        assert!(command("script teleport=x").is_err());
        assert!(command("snap now").is_err());
        assert!(command("jump").is_err());
        assert!(
            command("set VICTORY_NOPE=1")
                .unwrap_err()
                .contains("no setting")
        );
    }

    #[test]
    fn a_request_answers_each_line_in_order_and_ends_with_done() {
        let mut ran = Vec::new();
        let out = answer(
            "0007",
            "# a comment\nmark a\n\njump\nsnap\n",
            &mut |c| {
                ran.push(format!("{c:?}"));
                if *c == Command::Snap {
                    Err("snaps off".into())
                } else {
                    Ok(String::new())
                }
            },
            &|| false,
        );
        assert_eq!(ran, ["Mark(\"a\")", "Snap"]);
        assert_eq!(out[0], "serve: request 0007 mark a ok");
        assert!(
            out[1].starts_with("serve: request 0007 jump failed ("),
            "{}",
            out[1]
        );
        assert_eq!(out[2], "serve: request 0007 snap failed (snaps off)");
        assert_eq!(out[3], "serve: request 0007 done");
    }

    #[test]
    fn a_request_that_is_not_utf8_runs_nothing_and_is_answered() {
        let mut ran = 0;
        let out = answer_bytes(
            "0009",
            b"mark a\n\xff\xfeexit\n".to_vec(),
            &mut |_| {
                ran += 1;
                Ok(String::new())
            },
            &|| true,
        );
        assert_eq!(ran, 0);
        assert_eq!(
            out,
            [
                "serve: request 0009 read failed (not UTF-8 at byte 7; nothing run)",
                "serve: request 0009 done"
            ]
        );
        let out = answer_bytes(
            "0010",
            b"mark a\n".to_vec(),
            &mut |_| Ok(String::new()),
            &|| true,
        );
        assert_eq!(out[0], "serve: request 0010 mark a ok");
    }

    #[test]
    fn requests_are_taken_in_name_order_and_only_whole_ones() {
        let dir = std::env::temp_dir().join(format!("victory-serve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["0002.req", "0001.req", "0003.req.tmp", "0000.out"] {
            std::fs::write(dir.join(name), "mark x\n").unwrap();
        }
        let names: Vec<String> = take(&dir)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["0001.req", "0002.req"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn with_stop_on_refusal_a_failed_line_ends_the_request_and_its_script_is_not_run() {
        let text = "mark request r begin\nset VICTORY_HOST_ALONE=1\nset VICTORY_PRELUDE_AHEAD=1\nscript teleport=1,2,3\nsnap\n";
        let run_all = |stop: bool| {
            let mut ran = Vec::new();
            let out = answer(
                "0002",
                text,
                &mut |c| {
                    ran.push(format!("{c:?}"));
                    match c {
                        Command::Set(v) if v.contains("PRELUDE_AHEAD") => {
                            Err("restart only".into())
                        }
                        _ => Ok(String::new()),
                    }
                },
                &|| stop,
            );
            (ran, out)
        };
        let (ran, out) = run_all(true);
        assert_eq!(
            ran.len(),
            3,
            "mark, set A, set B; not the script or the snap: {ran:?}"
        );
        assert_eq!(
            out[2],
            "serve: request 0002 set VICTORY_PRELUDE_AHEAD=1 failed (restart only)"
        );
        assert_eq!(
            out[3],
            "serve: request 0002 script teleport=1,2,3 skipped (after set VICTORY_PRELUDE_AHEAD=1 failed)"
        );
        assert_eq!(
            out[4],
            "serve: request 0002 snap skipped (after set VICTORY_PRELUDE_AHEAD=1 failed)"
        );
        assert_eq!(out[5], "serve: request 0002 done");
        let (ran, out) = run_all(false);
        assert_eq!(ran.len(), 5, "off: every line runs, as before");
        assert_eq!(out[3], "serve: request 0002 script teleport=1,2,3 ok");
    }
}
