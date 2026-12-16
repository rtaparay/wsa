// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `port-ack` and `fix-ack`: the Android common kernel's features on the 6.18 tree (ports of
//! `scripts/android/kernel/port-ack.py` and `fix-ack-618.py`). Both can run again on their own result.
//!
//! `port-ack <K>` puts the features 6.18 lacks into `<K>/wsl-6.18`. Sources: `<K>/ack-ports-6.6`
//! (files from AOSP kernel/common android15-6.6).
//!
//! - ashmem: `drivers/staging/android/` (`CONFIG_ASHMEM`);
//! - xt_quota2: `net/netfilter/` (`CONFIG_NETFILTER_XT_MATCH_QUOTA2[_LOG]`);
//! - uid_sys_stats: `drivers/misc/` (`CONFIG_UID_SYS_STATS`);
//! - xt_IDLETIMER: `net/netfilter/` (`CONFIG_NETFILTER_XT_TARGET_IDLETIMER`). ACK's version replaces
//!   upstream's, which refuses netd's rules ("--send_nl_msg" -> EOPNOTSUPP); ACK sends netd the
//!   INTERFACE/STATE/UID/TIME_NS uevents Android's network activity tracking
//!   (ConnectivityManager.isDefaultNetworkActive) is built on.
//!
//! `fix-ack <K>`, after it, adapts the android15-6.6 files to the 6.18 kernel API:
//!
//! - `xt_quota2.c`: strlcpy (removed in 6.8) -> strscpy, same arguments;
//! - `ashmem.c`: drop ACK's page_size_compat.h (16K page emulation); __PAGE_ALIGN -> PAGE_ALIGN;
//! - `uid_sys_stats.c`: ACK's task-exit profile notifier -> the sched_process_exit tracepoint (probes
//!   run with preemption off: the deferred-work allocation becomes GFP_ATOMIC); ACK's per-task fsync
//!   counter (ioac.syscfs) does not exist upstream: reported as 0;
//! - `xt_IDLETIMER.c`: from_timer -> timer_container_of and del_timer -> timer_delete (6.16 names),
//!   alarm callbacks return nothing (6.17), sock_i_uid -> sk_uid (6.17);
//! - `cgroup-v1.c`: ACK lets a CAP_SYS_NICE holder move other users' tasks between cgroup v1 groups;
//!   without it system_server cannot put apps into the top-app/foreground/background cpusets
//!   ("AddTidToCgroup failed ... Permission denied") and Android's scheduling policy for apps does
//!   nothing.

use crate::error::{At, Result, fail};
use std::fs;
use std::path::Path;

const TREE: &str = "wsl-6.18";
const SOURCES: &str = "ack-ports-6.6";

const COPIES: &[(&str, &str)] = &[
    ("drivers_staging_android_ashmem.c", "drivers/staging/android/ashmem.c"),
    ("drivers_staging_android_ashmem.h", "drivers/staging/android/ashmem.h"),
    (
        "drivers_staging_android_uapi_ashmem.h",
        "drivers/staging/android/uapi/ashmem.h",
    ),
    ("drivers_staging_android_Kconfig", "drivers/staging/android/Kconfig"),
    ("drivers_staging_android_Makefile", "drivers/staging/android/Makefile"),
    ("net_netfilter_xt_quota2.c", "net/netfilter/xt_quota2.c"),
    (
        "include_linux_netfilter_xt_quota2.h",
        "include/linux/netfilter/xt_quota2.h",
    ),
    ("drivers_misc_uid_sys_stats.c", "drivers/misc/uid_sys_stats.c"),
    ("net_netfilter_xt_IDLETIMER.c", "net/netfilter/xt_IDLETIMER.c"),
];

const QUOTA2_KCONFIG: &str = "config NETFILTER_XT_MATCH_QUOTA2\n\
\ttristate '\"quota2\" match support'\n\
\tdepends on NETFILTER_ADVANCED\n\
\thelp\n\
\t  This option adds a `quota2' match, which allows to match on a\n\
\t  byte counter correctly and not per CPU.\n\
\t  It allows naming the quotas.\n\
\t  This is based on http://xtables-addons.git.sourceforge.net\n\
\n\
\t  If you want to compile it as a module, say M here and read\n\
\t  <file:Documentation/kbuild/modules.txt>.  If unsure, say `N'.\n\
\n\
config NETFILTER_XT_MATCH_QUOTA2_LOG\n\
\tbool '\"quota2\" Netfilter LOG support'\n\
\tdepends on NETFILTER_XT_MATCH_QUOTA2\n\
\tdefault n\n\
\thelp\n\
\t  This option allows `quota2' to log ONCE when a quota limit\n\
\t  is passed. It logs via NETLINK using the NETLINK_NFLOG family.\n\
\t  It logs similarly to how ipt_ULOG would without data.\n\
\n\
\t  If unsure, say `N'.\n\
\n";
const UID_KCONFIG: &str = "config UID_SYS_STATS\n\
\tbool \"Per-UID statistics\"\n\
\tdepends on PROFILING && TASK_XACCT && TASK_IO_ACCOUNTING\n\
\thelp\n\
\t  Per UID based cpu time statistics exported to /proc/uid_cputime\n\
\t  Per UID based io statistics exported to /proc/uid_io\n\
\t  Per UID based procstat control in /proc/uid_procstat\n\
\n";

/// A text and the line of a file it goes before or after.
struct Insert {
    file: &'static str,
    anchor: &'static str,
    text: &'static str,
    before: bool,
}

const INSERTS: &[Insert] = &[
    Insert {
        file: "net/netfilter/Kconfig",
        anchor: "config NETFILTER_XT_MATCH_RATEEST\n",
        text: QUOTA2_KCONFIG,
        before: true,
    },
    Insert {
        file: "net/netfilter/Makefile",
        anchor: "obj-$(CONFIG_NETFILTER_XT_MATCH_QUOTA) += xt_quota.o\n",
        text: "obj-$(CONFIG_NETFILTER_XT_MATCH_QUOTA2) += xt_quota2.o\n",
        before: false,
    },
    Insert {
        file: "drivers/staging/Kconfig",
        anchor: "source \"drivers/staging/rtl8723bs/Kconfig\"\n",
        text: "source \"drivers/staging/android/Kconfig\"\n\n",
        before: true,
    },
    Insert {
        file: "drivers/staging/Makefile",
        anchor: "obj-y\t\t\t\t+= media/\n",
        text: "obj-y\t\t\t\t+= android/\n",
        before: false,
    },
    Insert {
        file: "drivers/misc/Kconfig",
        anchor: "source \"drivers/misc/keba/Kconfig\"\n",
        text: UID_KCONFIG,
        before: true,
    },
    Insert {
        file: "drivers/misc/Makefile",
        anchor: "obj-y\t\t\t\t+= keba/\n",
        text: "obj-$(CONFIG_UID_SYS_STATS)\t+= uid_sys_stats.o\n",
        before: true,
    },
];

/// The edits of one file: what is there, and what takes its place.
type Edits = (&'static str, &'static [(&'static str, &'static str)]);

const EDITS: &[Edits] = &[
    ("net/netfilter/xt_quota2.c", &[("strlcpy(", "strscpy(")]),
    (
        "net/netfilter/xt_IDLETIMER.c",
        &[
            ("from_timer(timer, t, timer)", "timer_container_of(timer, t, timer)"),
            ("del_timer(&timer->timer);", "timer_delete(&timer->timer);"),
            (
                "static enum alarmtimer_restart idletimer_tg_alarmproc(struct alarm *alarm,\n\
\t\t\t\t\t\t\t  ktime_t now)",
                "static void idletimer_tg_alarmproc(struct alarm *alarm, ktime_t now)",
            ),
            (
                "\tschedule_work(&timer->work);\n\
\treturn ALARMTIMER_NORESTART;\n\
}",
                "\tschedule_work(&timer->work);\n\
}",
            ),
            ("sock_i_uid(skb_to_full_sk(skb))", "sk_uid(skb_to_full_sk(skb))"),
        ],
    ),
    (
        "drivers/staging/android/ashmem.c",
        &[
            ("#include <linux/page_size_compat.h>\n", ""),
            ("__PAGE_ALIGN(asma->size)", "PAGE_ALIGN(asma->size)"),
            // mm->get_unmapped_area went away in 6.10; mm_get_unmapped_area() takes the same arguments
            (
                "\treturn current->mm->get_unmapped_area(file, addr, len, pgoff, flags);",
                "\treturn mm_get_unmapped_area(current->mm, file, addr, len, pgoff, flags);",
            ),
            // static shrinkers went away in 6.7: shrinker_alloc() + shrinker_register()
            (
                "static struct shrinker ashmem_shrinker = {\n\
\t.count_objects = ashmem_shrink_count,\n\
\t.scan_objects = ashmem_shrink_scan,\n\
\t/*\n\
\t * XXX (dchinner): I wish people would comment on why they need on\n\
\t * significant changes to the default value here\n\
\t */\n\
\t.seeks = DEFAULT_SEEKS * 4,\n\
};\n",
                "static struct shrinker *ashmem_shrinker;\n",
            ),
            (
                "\t\t\tret = ashmem_shrink_count(&ashmem_shrinker, &sc);\n\
\t\t\tashmem_shrink_scan(&ashmem_shrinker, &sc);\n",
                "\t\t\tret = ashmem_shrink_count(ashmem_shrinker, &sc);\n\
\t\t\tashmem_shrink_scan(ashmem_shrinker, &sc);\n",
            ),
            (
                "\tret = register_shrinker(&ashmem_shrinker, \"android-ashmem\");\n\
\tif (ret) {\n\
\t\tpr_err(\"failed to register shrinker!\\n\");\n\
\t\tgoto out_demisc;\n\
\t}\n",
                "\tashmem_shrinker = shrinker_alloc(0, \"android-ashmem\");\n\
\tif (!ashmem_shrinker) {\n\
\t\tpr_err(\"failed to register shrinker!\\n\");\n\
\t\tret = -ENOMEM;\n\
\t\tgoto out_demisc;\n\
\t}\n\
\tashmem_shrinker->count_objects = ashmem_shrink_count;\n\
\tashmem_shrinker->scan_objects = ashmem_shrink_scan;\n\
\tashmem_shrinker->seeks = DEFAULT_SEEKS * 4;\n\
\tshrinker_register(ashmem_shrinker);\n",
            ),
        ],
    ),
    (
        "drivers/misc/uid_sys_stats.c",
        &[
            ("#include <linux/profile.h>\n", "#include <trace/events/sched.h>\n"),
            (
                "\tio_slot->fsync += ioac->syscfs;\n",
                "\t/* upstream task_io_accounting has no fsync counter (ACK's syscfs) */\n",
            ),
            ("\t\t\t\tio.fsync += t->ioac.syscfs;\n", ""),
            (
                "\t\tusw = kmalloc(sizeof(struct update_stats_work), GFP_KERNEL);",
                "\t\tusw = kmalloc(sizeof(struct update_stats_work), GFP_ATOMIC);",
            ),
            (
                "static struct notifier_block process_notifier_block = {\n\
\t.notifier_call\t= process_notifier,\n\
};\n",
                "/* ACK hooks task exit with profile_event_register(PROFILE_TASK_EXIT); upstream has the\n\
\x20* sched_process_exit tracepoint in the same do_exit() path, while task->ioac is still valid. */\n\
static void uid_sys_stats_task_exit(void *data, struct task_struct *task, bool group_dead)\n\
{\n\
\tprocess_notifier(NULL, 0, task);\n\
}\n",
            ),
            (
                "\tprofile_event_register(PROFILE_TASK_EXIT, &process_notifier_block);\n",
                "\tregister_trace_sched_process_exit(uid_sys_stats_task_exit, NULL);\n",
            ),
        ],
    ),
    // ACK behaviour on upstream code (no config switch): the same check as ACK 5.15 / 6.6 / 6.12
    (
        "kernel/cgroup/cgroup-v1.c",
        &[(
            "\t    !uid_eq(cred->euid, tcred->suid))\n\
\t\tret = -EACCES;",
            "\t    !uid_eq(cred->euid, tcred->suid) &&\n\
\t    !ns_capable(tcred->user_ns, CAP_SYS_NICE))\n\
\t\tret = -EACCES;",
        )],
    ),
];

/// `port-ack <K>`.
pub fn port(k: &Path) -> Result<()> {
    let (tree, sources) = (k.join(TREE), k.join(SOURCES));
    for (from, to) in COPIES {
        let (from, to) = (sources.join(from), tree.join(to));
        super::files::make_parent(&to)?;
        let data = fs::read(&from).at(&from)?;
        fs::write(&to, data).at(&to)?;
    }
    for insert in INSERTS {
        let path = tree.join(insert.file);
        let text = fs::read_to_string(&path).at(&path)?;
        match insert.apply(&text)? {
            None => println!("{}: already there", insert.file),
            Some(text) => {
                fs::write(&path, text).at(&path)?;
                println!("{}: inserted", insert.file);
            }
        }
    }
    Ok(())
}

impl Insert {
    /// The file with the text in it; nothing if its first line is there already.
    fn apply(&self, text: &str) -> Result<Option<String>> {
        if self.text.lines().next().is_some_and(|line| text.contains(line)) {
            return Ok(None);
        }
        let found = text.matches(self.anchor).count();
        if found != 1 {
            let anchor = self.anchor.trim_end();
            return Err(fail(format!(
                "{}: \"{anchor}\" is there {found} times, not once",
                self.file
            )));
        }
        let both = if self.before {
            [self.text, self.anchor].concat()
        } else {
            [self.anchor, self.text].concat()
        };
        Ok(Some(text.replace(self.anchor, &both)))
    }
}

/// `fix-ack <K>`.
pub fn fix(k: &Path) -> Result<()> {
    for (file, edits) in EDITS {
        let path = k.join(TREE).join(file);
        let text = fs::read_to_string(&path).at(&path)?;
        fs::write(&path, edit(file, text, edits)?).at(&path)?;
        println!("{file} ok");
    }
    Ok(())
}

fn edit(file: &str, mut text: String, edits: &[(&str, &str)]) -> Result<String> {
    for (old, new) in edits {
        if text.contains(old) {
            text = text.replace(old, new);
        } else if !text.contains(new) {
            // Neither the original nor what an earlier run made of it.
            return Err(fail(format!("{file}: not found: {old}")));
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_once_at_its_anchor() {
        let makefile = &INSERTS[1];
        let text = format!("a\n{}b\n", makefile.anchor);
        let once = makefile.apply(&text).unwrap().unwrap();
        assert_eq!(once, format!("a\n{}{}b\n", makefile.anchor, makefile.text));
        assert_eq!(makefile.apply(&once).unwrap(), None);
        assert!(makefile.apply("a\n").is_err());
        assert!(makefile.apply(&text.repeat(2)).is_err());
    }

    #[test]
    fn every_edit_can_run_again() {
        for (file, edits) in EDITS {
            let text: String = edits.iter().map(|(old, _)| format!("{old}\n--\n")).collect();
            let once = edit(file, text, edits).unwrap();
            assert!(edits.iter().all(|(old, _)| !once.contains(old)), "{file}");
            assert_eq!(edit(file, once.clone(), edits).unwrap(), once);
            let known = edits.iter().any(|(_, new)| !new.is_empty());
            assert_eq!(edit(file, String::new(), edits).is_err(), known);
        }
    }
}
