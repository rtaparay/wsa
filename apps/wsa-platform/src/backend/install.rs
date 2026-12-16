// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `check`, `install`, `uninstall`, `verify`, `stop`, `backup`, `restore` and `discard-previous`
//! (`Check`, `Install`, `Uninstall` and the bodies in `Run` of `legacy/src/app/Cli.cpp`).
use super::{bar, done, fail, folder_of, format, level, need_elevation, of_total, source_of, text};
use crate::system::System;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use wsa_apk::format_bytes;
use wsa_cli::{Args, Level, Output, exit};
use wsa_core::Message;
use wsa_core::backup as data;
use wsa_core::config::{APP_VERSION, PRODUCT};
use wsa_core::install::{Callbacks, Options, english, make_plan, read_state};
use wsa_core::progress::Progress;
use wsa_core::release::ReleaseState;
use wsa_core::uninstall::Removal;
use wsa_hyperv::VmStop;
use wsa_lang::ids::{
    IDS_BACKUP_NOT_ONE, IDS_LOG_BACKUP_DONE, IDS_LOG_DISCARDED, IDS_LOG_RESTORE_DONE, IDS_STATUS_REMOVED,
    IDS_STATUS_REMOVED_ALL, IDS_STATUS_WSA_NOT_RUNNING, IDS_STATUS_WSA_STOP_FAILED, IDS_STATUS_WSA_STOPPED,
    IDS_STATUS_WSA_TERMINATED,
};

pub(super) fn check(con: &mut dyn Output, sys: &dyn System, args: &Args) -> i32 {
    let url = source_of(args, sys.store());
    let manifest = match sys.load_manifest(&url) {
        Ok(manifest) => manifest,
        Err(e) => return fail(con, e, exit::UNAVAILABLE),
    };
    let folder = folder_of(args, sys.store());
    let state = read_state(&folder);
    let plan = make_plan(&manifest, &state, &sys.inspect(), &folder);
    con.line(&format!(
        "{} {}  {}  {}",
        manifest.name, manifest.version, manifest.android, manifest.variant
    ));
    con.line(&format!("Source  {url}"));
    con.line(&format!("Folder  {}", folder.display()));
    let origin = if manifest.official {
        "official (publisher signature)"
    } else if manifest.catalog.as_ref().is_none_or(Vec::is_empty) {
        "unofficial (not signed)"
    } else {
        "unofficial (signature not valid for this manifest)"
    };
    con.line(&format!("Release {origin}"));
    if let Some(app) = wsa_manifest::newer_app(&manifest, APP_VERSION, sys.official_features())
        .filter(|app| wsa_core::update::own_setup(app))
    {
        con.line(&format!(
            "Update  {PRODUCT} {} is available (this is {APP_VERSION}); the window installs it: Help > Update {PRODUCT}",
            app.version
        ));
    }
    if wsa_manifest::app_too_old(&manifest, APP_VERSION)
        && let Some(minimum) = manifest.app.as_ref().and_then(|a| a.minimum.as_ref())
    {
        con.line(&format!("Needs   {PRODUCT} {minimum} or newer to install this release"));
    }
    con.line("");
    for item in &plan.items {
        let c = item.component;
        con.line(&format!(
            "  {:<11} {:<22} {:>10} -> {:>10}  {}",
            c.id,
            c.target,
            format_bytes(c.packed_size),
            format_bytes(c.size),
            if item.needed { "download" } else { "installed" }
        ));
    }
    con.line("");
    let download = format_bytes(plan.download_bytes);
    if plan.up_to_date() {
        con.status(Level::Success, "up to date");
    } else if plan.older {
        con.status(
            Level::Success,
            &format!(
                "{} is installed, newer than this source's {}: nothing to update \
                 (\"install --older\" goes back to it, {download} to download)",
                state.version, manifest.version
            ),
        );
    } else {
        let unpacked = format_bytes(plan.disk_bytes);
        con.line(&format!("To download: {download}, unpacked: {unpacked}"));
    }
    exit::OK
}

/// What a running job says, on its way from the job's threads to the console.
enum Event {
    Progress(Progress),
    Log(wsa_core::Level, Message),
    Confirm(Message, mpsc::Sender<bool>),
}

/// Runs `job` on a thread of its own and shows what it says here, in order: its callbacks come
/// from two threads at once (downloading and unpacking), and the console belongs to this one.
fn with_callbacks<T: Send>(
    job: impl FnOnce(&Callbacks<'_>) -> T + Send,
    mut progress: impl FnMut(&Progress),
    mut log: impl FnMut(Level, &str),
    mut confirm: impl FnMut(&str) -> bool,
) -> T {
    let (send, receive) = mpsc::channel::<Event>();
    std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            // The receiving loop below outlives the job: a send does not fail.
            job(&Callbacks {
                progress: &|p| drop(send.send(Event::Progress(p.clone()))),
                log: &|l, m| drop(send.send(Event::Log(l, m))),
                confirm: &|question| {
                    let (answer, answered) = mpsc::channel();
                    let _ = send.send(Event::Confirm(question.clone(), answer));
                    answered.recv().unwrap_or(false)
                },
                localize: &english,
            })
        });
        for event in receive {
            match event {
                Event::Progress(p) => progress(&p),
                Event::Log(l, m) => log(level(l), &m.to_string()),
                Event::Confirm(question, answer) => drop(answer.send(confirm(&question.to_string()))),
            }
        }
        worker.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

pub(super) fn install(con: &mut dyn Output, sys: &dyn System, args: &Args) -> i32 {
    if !sys.is_elevated() {
        return need_elevation(con);
    }
    let url = source_of(args, sys.store());
    con.status(Level::Info, &format!("manifest {url}"));
    let manifest = match sys.load_manifest(&url) {
        Ok(manifest) => manifest,
        Err(e) => return fail(con, e, exit::UNAVAILABLE),
    };
    con.set_progress_enabled(!args.no_progress);
    let options = Options {
        folder: folder_of(args, sys.store()),
        register_package: !args.files_only,
        keep_downloads: args.keep_downloads,
        allow_older: args.older,
    };
    let shared = RefCell::new(&mut *con);
    let outcome = with_callbacks(
        |cb| sys.install(&manifest, &options, cb),
        |p| {
            if p.permille < 0 {
                return;
            }
            let mut detail = of_total(p.done, p.total);
            if p.speed != 0 {
                detail += &format!("  {}/s", format_bytes(p.speed));
            }
            bar(&mut **shared.borrow_mut(), p, &detail);
        },
        |level, text| shared.borrow_mut().status(level, text),
        |question| {
            let mut con = shared.borrow_mut();
            con.line(question);
            con.line(if args.yes {
                "  --yes: accepted"
            } else {
                "  not accepted (add --yes to accept)"
            });
            args.yes
        },
    );
    con.end_progress();
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(e) => {
            let code = if e.is_canceled() { exit::CANCELED } else { exit::FAILED };
            return fail(con, e, code);
        }
    };
    con.status(
        Level::Success,
        &format!(
            "{} {} installed in {}",
            manifest.name,
            manifest.version,
            options.folder.display()
        ),
    );
    if outcome.restart_needed {
        con.status(
            Level::Warning,
            "restart Windows to finish enabling Virtual Machine Platform",
        );
        return exit::RESTART;
    }
    exit::OK
}

/// What `uninstall` would do, without `--yes`.
fn describe_removal(sys: &dyn System, folder: &Path, all: bool) -> String {
    let data = sys.package_data_folder();
    let (folder, shown) = (folder.display(), data.display());
    if all {
        format!(
            "uninstall --all removes {PRODUCT} ({folder}) and everything WSA left in Windows, including the Android apps, \
             their data and the Google account sign-in ({} in {shown}).",
            format_bytes(sys.folder_size(&data))
        )
    } else {
        format!(
            "uninstall removes {PRODUCT} ({folder}); the Android apps and their data stay in {shown} for the next installation."
        )
    }
}

pub(super) fn uninstall(con: &mut dyn Output, sys: &dyn System, args: &Args) -> i32 {
    if !sys.is_elevated() {
        return need_elevation(con);
    }
    let folder = folder_of(args, sys.store());
    if !args.yes {
        con.line(&describe_removal(sys, &folder, args.all));
        con.line("  not done (add --yes to confirm)");
        return exit::CANCELED;
    }
    let (mode, removed) = if args.all {
        (Removal::Everything, IDS_STATUS_REMOVED_ALL)
    } else {
        (Removal::KeepData, IDS_STATUS_REMOVED)
    };
    // Installed with Setup: Windows Installer removes the app, and calls back here (--from-setup)
    // before it removes its own files.
    if !args.from_setup
        && let Some(product) = sys.setup_product()
    {
        // A copy outside the folder Setup removes waits for the end, as `uninstall --yes` followed
        // by `install` in a script needs; the installed copy has to end first.
        let wait = !sys.runs_from_host_folder();
        if !wait {
            let line = format!("{PRODUCT} Setup ({product}) removes {PRODUCT} now");
            con.status(Level::Info, &line);
        }
        if let Err(e) = sys.remove_through_setup(&product, args.all, wait) {
            return fail(con, e, exit::FAILED);
        }
        if wait {
            con.status(Level::Success, &text(removed));
        }
        return exit::OK;
    }
    let outcome = with_callbacks(
        |cb| sys.uninstall(&folder, mode, cb),
        |_| {},
        |level, text| con.status(level, text),
        |_| true,
    );
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(e) => return fail(con, e, exit::FAILED),
    };
    if !outcome.leftovers.is_empty() {
        let line = format!("{} item(s) could not be removed (see above)", outcome.leftovers.len());
        con.status(Level::Warning, &line);
        return exit::FAILED;
    }
    con.status(Level::Success, &text(removed));
    if outcome.restart_needed {
        con.status(
            Level::Warning,
            "restart Windows to finish disabling Virtual Machine Platform",
        );
        return exit::RESTART;
    }
    exit::OK
}

/// The background host's check, run here: the WSA package folder, or the given one.
pub(super) fn verify(con: &mut dyn Output, sys: &dyn System, folder: Option<&str>) -> i32 {
    let folder = folder
        .map(PathBuf::from)
        .or_else(|| sys.wsa_folder())
        .unwrap_or_default();
    let state = sys.verify_installed(&folder);
    if folder.as_os_str().is_empty() {
        con.line("Folder  (WSA not installed)");
    } else {
        con.line(&format!("Folder  {}", folder.display()));
    }
    match state {
        ReleaseState::Official => {
            con.status(Level::Success, &format!("official {PRODUCT} release, unchanged"));
            exit::OK
        }
        ReleaseState::Modified => fail(
            con,
            "official release, but its Android files were changed after installing",
            exit::FAILED,
        ),
        ReleaseState::Missing => fail(con, "WSA is not installed", exit::UNAVAILABLE),
        _ => fail(
            con,
            format!("not an official {PRODUCT} release (no valid publisher signature)"),
            exit::FAILED,
        ),
    }
}

pub(super) fn stop(con: &mut dyn Output, sys: &dyn System) -> i32 {
    if !sys.is_elevated() {
        return need_elevation(con);
    }
    let (level, id) = match sys.stop_wsa() {
        VmStop::ShutDown => (Level::Success, IDS_STATUS_WSA_STOPPED),
        VmStop::Terminated => (Level::Warning, IDS_STATUS_WSA_TERMINATED),
        VmStop::NotRunning => (Level::Info, IDS_STATUS_WSA_NOT_RUNNING),
        VmStop::Failed => return fail(con, text(IDS_STATUS_WSA_STOP_FAILED), exit::FAILED),
    };
    con.status(level, &text(id));
    exit::OK
}

/// The data a restoration replaced, as the messages name it.
fn previous_folder() -> String {
    let folder = data::data_folder().join(data::previous_folder_name());
    folder.display().to_string()
}

pub(super) fn backup(con: &mut dyn Output, sys: &dyn System, folder: &str, args: &Args) -> i32 {
    if !sys.is_elevated() {
        return need_elevation(con);
    }
    con.set_progress_enabled(!args.no_progress);
    let state = read_state(&wsa_core::paths::default_folder());
    let shared = RefCell::new(&mut *con);
    let saved = sys.backup(Path::new(folder), &state.version, &|p| {
        bar(&mut **shared.borrow_mut(), p, &of_total(p.done, p.total));
    });
    con.end_progress();
    match saved {
        Ok(saved) => {
            let bytes = data::read(&saved).map_or(0, |info| info.bytes);
            let line = format(IDS_LOG_BACKUP_DONE, &[&saved.display(), &format_bytes(bytes)]);
            con.status(Level::Success, &line);
            exit::OK
        }
        Err(e) => fail(con, e, exit::FAILED),
    }
}

pub(super) fn restore(con: &mut dyn Output, sys: &dyn System, folder: &str, args: &Args) -> i32 {
    if !sys.is_elevated() {
        return need_elevation(con);
    }
    let Some(info) = data::read(Path::new(folder)) else {
        return fail(con, format(IDS_BACKUP_NOT_ONE, &[&folder]), exit::FAILED);
    };
    con.line(&format!(
        "Backup of {} (Android {}, {})",
        info.created,
        info.release,
        format_bytes(info.bytes)
    ));
    if !args.yes {
        let text = "restoring replaces Android's data: add --yes to confirm";
        return fail(con, text, exit::USAGE);
    }
    con.set_progress_enabled(!args.no_progress);
    let shared = RefCell::new(&mut *con);
    let restored = sys.restore(Path::new(folder), &|p| {
        bar(&mut **shared.borrow_mut(), p, &of_total(p.done, p.total));
    });
    con.end_progress();
    done(con, restored, &format(IDS_LOG_RESTORE_DONE, &[&previous_folder()]))
}

pub(super) fn discard_previous(con: &mut dyn Output, sys: &dyn System, args: &Args) -> i32 {
    let bytes = sys.previous_bytes();
    if bytes == 0 {
        con.status(Level::Info, "no data from before a restore is kept");
        return exit::OK;
    }
    let size = format_bytes(bytes);
    if !args.yes {
        let text = format!(
            "{size} from before the last restore is kept in {}: add --yes to delete it",
            previous_folder()
        );
        return fail(con, text, exit::USAGE);
    }
    done(con, sys.discard_previous(), &format(IDS_LOG_DISCARDED, &[&size]))
}
