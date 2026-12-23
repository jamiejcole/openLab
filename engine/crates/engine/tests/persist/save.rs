// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Atomic save, rolling backups and the writer thread (NFR-04, NFR-06).

use std::fs;
use std::io;

use crate::common::*;
use crate::writer::at_rev;
use openlab_core::{backup_file_name, parse_backup_name};
use openlab_engine::persist::{
    PersistError, SaveWriter, Stage, save_workspace, save_workspace_with,
};

#[test]
fn save_new_file_and_reload_equal() {
    let env = env();
    let ws = renamed("First");
    let report = save_workspace(&env.dirs, &env.show_path(), &ws, 1000).unwrap();
    assert!(report.backup.is_none(), "nothing to back up yet");
    assert!(report.warnings.is_empty());
    assert_eq!(reload(&env.show_path()), ws);
    assert_eq!(
        names(&env.show_dir()),
        vec!["My Show.openlab"],
        "no tmp left"
    );
}

#[test]
fn save_over_existing_keeps_previous_as_backup() {
    let env = env();
    let (a, b) = (renamed("A"), renamed("B"));
    save_workspace(&env.dirs, &env.show_path(), &a, 1000).unwrap();
    let old_bytes = fs::read(env.show_path()).unwrap();
    let report = save_workspace(&env.dirs, &env.show_path(), &b, 2000).unwrap();

    assert_eq!(reload(&env.show_path()), b);
    let backup = report.backup.unwrap();
    assert_eq!(fs::read(&backup).unwrap(), old_bytes);
    assert_eq!(
        backup.file_name().unwrap().to_str().unwrap(),
        backup_file_name(2000)
    );
    assert_eq!(
        backup.parent().unwrap(),
        openlab_engine::persist::backups_dir(&env.show_path()).unwrap()
    );
}

#[test]
fn failure_before_rename_leaves_original_byte_identical() {
    for failing in [Stage::TmpWritten, Stage::TmpSynced] {
        let env = env();
        save_workspace(&env.dirs, &env.show_path(), &renamed("A"), 1000).unwrap();
        let before = fs::read(env.show_path()).unwrap();
        let backups_before = names(&env.show_dir());

        let result =
            save_workspace_with(&env.dirs, &env.show_path(), &renamed("B"), 2000, |stage| {
                if stage == failing {
                    Err(io::Error::other("injected"))
                } else {
                    Ok(())
                }
            });
        assert!(
            matches!(result, Err(PersistError::Io { .. })),
            "{failing:?}: {result:?}"
        );
        assert_eq!(fs::read(env.show_path()).unwrap(), before, "{failing:?}");
        assert_eq!(
            names(&env.show_dir()),
            vec!["My Show.openlab"],
            "tmp removed"
        );
        // The failed attempt leaves no backup, and no folder for one.
        assert_eq!(names(&env.show_dir()), backups_before);
    }
}

#[test]
fn leftover_tmp_files_are_never_clobbered_or_followed() {
    let env = env();
    save_workspace(&env.dirs, &env.show_path(), &renamed("A"), 1000).unwrap();
    // A crash leaves a half-written temp file; a user may also have a file of the old fixed
    // temp name. Neither is touched, and neither stops the next save.
    let crash_tmp = env.show_dir().join("My Show.openlab.4242-0.tmp");
    let users = env.show_dir().join("My Show.openlab.tmp");
    fs::write(&crash_tmp, b"{\"format_version\": 1, \"workspa").unwrap();
    fs::write(&users, b"mine").unwrap();
    assert_eq!(reload(&env.show_path()).name, "A");

    save_workspace(&env.dirs, &env.show_path(), &renamed("B"), 2000).unwrap();
    assert_eq!(reload(&env.show_path()).name, "B");
    assert_eq!(fs::read(&users).unwrap(), b"mine");
    assert!(crash_tmp.exists());
}

#[test]
fn each_write_uses_its_own_temp_name() {
    let env = env();
    let target = env.show_dir().join("x.bin");
    let mut seen = Vec::new();
    for _ in 0..3 {
        openlab_engine::persist::write_atomic_with(&target, b"data", |_| {
            let tmps: Vec<_> = names(&env.show_dir())
                .into_iter()
                .filter(|n| n.ends_with(".tmp"))
                .collect();
            assert_eq!(tmps.len(), 1, "exactly this write's temp file: {tmps:?}");
            seen.push(tmps[0].clone());
            Ok(())
        })
        .unwrap();
    }
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), 3);
}

#[test]
fn recovery_file_survives_a_failed_save_and_goes_only_after_the_rename() {
    for failing in [Stage::TmpWritten, Stage::TmpSynced] {
        let env = env();
        let ws = renamed("A");
        save_workspace(&env.dirs, &env.show_path(), &ws, 1000).unwrap();
        let mut edited = renamed("Edited");
        edited.id = ws.id;
        let recovery =
            openlab_engine::persist::write_recovery(&env.dirs, &edited, Some(&env.show_path()))
                .unwrap();
        let before = fs::read(&recovery).unwrap();

        let result = save_workspace_with(&env.dirs, &env.show_path(), &edited, 2000, |stage| {
            assert!(recovery.exists(), "recovery must outlive the temp write");
            if stage == failing {
                Err(io::Error::other("injected"))
            } else {
                Ok(())
            }
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&recovery).unwrap(), before, "{failing:?}");
    }
    // And on success it is gone, but only after every checkpoint passed.
    let env = env();
    let ws = renamed("A");
    let recovery =
        openlab_engine::persist::write_recovery(&env.dirs, &ws, Some(&env.show_path())).unwrap();
    save_workspace_with(&env.dirs, &env.show_path(), &ws, 1, |_| {
        assert!(recovery.exists());
        Ok(())
    })
    .unwrap();
    assert!(!recovery.exists());
}

#[test]
fn failed_save_rotates_nothing_out() {
    let env = env();
    // Ten minutes apart, so no two backups share a minute.
    for i in 0..3_i64 {
        save_workspace(
            &env.dirs,
            &env.show_path(),
            &renamed(&format!("v{i}")),
            i * 600_000,
        )
        .unwrap();
    }
    let dir = openlab_engine::persist::backups_dir(&env.show_path()).unwrap();
    let before = names(&dir);
    assert_eq!(before.len(), 2);
    let result = save_workspace_with(
        &env.dirs,
        &env.show_path(),
        &renamed("v3"),
        9_000_000,
        |_| Err(io::Error::other("injected")),
    );
    assert!(result.is_err());
    assert_eq!(names(&dir), before, "nothing deleted, nothing added");
}

#[test]
fn unwritable_destination_is_a_typed_error() {
    let env = env();
    // Missing folder.
    let missing = env.root.path().join("nope").join("x.openlab");
    let error = save_workspace(&env.dirs, &missing, &renamed("A"), 1).unwrap_err();
    assert!(matches!(error, PersistError::Io { .. }));
    assert!(!env.root.path().join("nope").exists());

    // Destination is a folder: the rename fails, the temp file is cleaned up.
    let dir_dest = env.show_dir().join("Folder.openlab");
    fs::create_dir(&dir_dest).unwrap();
    let error = save_workspace(&env.dirs, &dir_dest, &renamed("A"), 1).unwrap_err();
    assert!(matches!(error, PersistError::Io { .. }));
    assert_eq!(names(&env.show_dir()), vec!["Folder.openlab"]);
}

#[test]
fn workspace_that_would_not_load_back_writes_nothing() {
    let env = env();
    save_workspace(&env.dirs, &env.show_path(), &renamed("A"), 1000).unwrap();
    let before = fs::read(env.show_path()).unwrap();

    let mut bad = renamed("B");
    let first = bad.cue_lists[0].cues[0].clone();
    bad.cue_lists[0].cues.push(first); // duplicate cue id
    let error = save_workspace(&env.dirs, &env.show_path(), &bad, 2000).unwrap_err();
    assert!(matches!(error, PersistError::Serialize(_)));
    assert_eq!(fs::read(env.show_path()).unwrap(), before);
    assert!(
        !openlab_engine::persist::backups_dir(&env.show_path())
            .unwrap()
            .exists()
    );
}

/// Writes `n` empty-looking backups into the folder of the show, `ages_ms` before `now`.
fn plant_backups(env: &Env, now: i64, ages_ms: impl IntoIterator<Item = i64>) -> Vec<String> {
    let dir = openlab_engine::persist::backups_dir(&env.show_path()).unwrap();
    fs::create_dir_all(&dir).unwrap();
    ages_ms
        .into_iter()
        .map(|age| {
            let name = backup_file_name(now - age);
            fs::write(dir.join(&name), b"old").unwrap();
            name
        })
        .collect()
}

#[test]
fn rotation_thins_the_folder_to_twenty_of_the_last_hour_then_one_per_hour_then_one_per_day() {
    const MIN: i64 = 60_000;
    const HOUR: i64 = 60 * MIN;
    const DAY: i64 = 24 * HOUR;
    let env = env();
    let now = 40 * DAY + 12 * HOUR + 30 * MIN;
    save_workspace(&env.dirs, &env.show_path(), &renamed("v0"), now - 90 * MIN).unwrap();
    // 30 from the last hour, 100 s apart (the last 49 minutes).
    let recent = plant_backups(&env, now, (1..=30).map(|i| i * 100_000));
    // 5 from earlier the same day, 3 in the clock hour four hours back.
    let earlier = plant_backups(
        &env,
        now,
        [
            2 * HOUR,
            4 * HOUR + 5 * MIN,
            4 * HOUR + 15 * MIN,
            4 * HOUR + 25 * MIN,
            8 * HOUR,
        ],
    );
    // 4 from earlier days, 2 of them on one UTC day.
    let days = plant_backups(&env, now, [2 * DAY, 2 * DAY + 2 * HOUR, 3 * DAY, 9 * DAY]);

    save_workspace(&env.dirs, &env.show_path(), &renamed("v1"), now).unwrap();

    let dir = openlab_engine::persist::backups_dir(&env.show_path()).unwrap();
    let left = names(&dir);
    // The save's own backup (the previous file) is the newest of the last hour; with it the
    // hour keeps 20: itself and the 19 newest planted ones.
    let in_last_hour: Vec<&String> = left
        .iter()
        .filter(|n| parse_backup_name(n).is_some_and(|ms| now - ms < HOUR))
        .collect();
    assert_eq!(in_last_hour.len(), 20, "{left:?}");
    for name in &recent[..19] {
        assert!(left.contains(name), "a newer one of the hour was deleted");
    }
    assert!(
        !left.contains(&recent[19]),
        "the 20th-newest planted one goes"
    );
    // One per clock hour for the rest of the day: the three of one hour leave the newest.
    assert!(
        left.contains(&earlier[1]) && !left.contains(&earlier[2]) && !left.contains(&earlier[3])
    );
    assert!(left.contains(&earlier[0]) && left.contains(&earlier[4]));
    // One per UTC day beyond: the newer of the two on one day stays.
    assert!(left.contains(&days[0]) && !left.contains(&days[1]));
    assert!(left.contains(&days[2]) && left.contains(&days[3]));
}

/// With rotation off a backup still keeps one per minute (QLab 5: manual p. 101) and deletes
/// nothing else: saves at 12:05:00 and 12:05:30 leave the second's backup alone for 12:05, and 40
/// older backups a minute apart, which rotation would thin to one per hour, all stay.
#[test]
fn with_rotation_off_saves_keep_one_backup_per_minute_and_delete_nothing_else() {
    const MIN: i64 = 60_000;
    let env = env();
    let mut ws = renamed("v0");
    ws.settings.rotate_backups = false;
    let noon = 100 * 86_400_000 + 12 * 60 * MIN + 5 * MIN;
    save_workspace(&env.dirs, &env.show_path(), &ws, noon - 120 * MIN).unwrap();
    let planted = plant_backups(&env, noon, (61..=100).map(|m| m * MIN));
    ws.name = "v1".into();
    let first = save_workspace(&env.dirs, &env.show_path(), &ws, noon).unwrap();
    ws.name = "v2".into();
    let second = save_workspace(&env.dirs, &env.show_path(), &ws, noon + 30_000).unwrap();
    let (first, second) = (first.backup.unwrap(), second.backup.unwrap());
    assert!(!first.exists() && second.exists());
    let dir = openlab_engine::persist::backups_dir(&env.show_path()).unwrap();
    let left = names(&dir);
    assert_eq!(left.len(), planted.len() + 1, "{left:?}");
    assert!(planted.iter().all(|p| left.contains(p)));
}

#[test]
fn rotation_ignores_foreign_files_and_odd_names() {
    let env = env();
    let dir = openlab_engine::persist::backups_dir(&env.show_path()).unwrap();
    fs::create_dir_all(&dir).unwrap();
    for name in [
        "notes.txt",
        ".DS_Store",
        "\u{e9}t\u{e9}.openlab",
        "x.openlab.tmp",
    ] {
        fs::write(dir.join(name), b"mine").unwrap();
    }
    fs::create_dir(dir.join("20200101-000000-000.openlab.d")).unwrap();
    // Four saves within a second make three backups, of which the minute rule leaves the last.
    for i in 0..4_i64 {
        save_workspace(&env.dirs, &env.show_path(), &renamed("x"), i).unwrap();
    }
    let all = names(&dir);
    assert_eq!(
        all.iter()
            .filter(|n| parse_backup_name(n).is_some())
            .count(),
        1
    );
    for kept in [
        "notes.txt",
        ".DS_Store",
        "\u{e9}t\u{e9}.openlab",
        "x.openlab.tmp",
    ] {
        assert!(all.contains(&kept.to_owned()), "{kept} was deleted");
    }
}

#[test]
fn saves_in_the_same_millisecond_do_not_overwrite_backups() {
    let env = env();
    save_workspace(&env.dirs, &env.show_path(), &renamed("v0"), 1000).unwrap();
    // The backups alone: the minute rule after a save would leave one of them.
    for _ in 0..4 {
        openlab_engine::persist::backup_existing(&env.show_path(), 5000).unwrap();
    }
    assert_eq!(
        names(&openlab_engine::persist::backups_dir(&env.show_path()).unwrap()).len(),
        4
    );
}

#[test]
fn back_up_before_saving_off_makes_no_backup_and_no_folder() {
    let env = env();
    let mut ws = renamed("A");
    ws.settings.backup_before_saving = false;
    save_workspace(&env.dirs, &env.show_path(), &ws, 10).unwrap();
    ws.name = "B".into();
    let report = save_workspace(&env.dirs, &env.show_path(), &ws, 20).unwrap();
    assert!(report.backup.is_none());
    assert_eq!(names(&env.show_dir()), vec!["My Show.openlab"]);
}

#[test]
fn two_saves_in_one_minute_leave_the_last_backup_made_in_it() {
    let env = env();
    let t = 12 * 3_600_000;
    save_workspace(&env.dirs, &env.show_path(), &renamed("12:00"), t).unwrap();
    // Saved at 12:05: the 12:00 state is backed up.
    let first = save_workspace(&env.dirs, &env.show_path(), &renamed("12:05"), t + 300_000)
        .unwrap()
        .backup
        .unwrap();
    assert_eq!(reload(&first).name, "12:00");
    // Saved again 30 s later: the 12:05 state is backed up and the earlier backup of the minute
    // is replaced by it.
    let second = save_workspace(
        &env.dirs,
        &env.show_path(),
        &renamed("12:05:30"),
        t + 330_000,
    )
    .unwrap()
    .backup
    .unwrap();
    assert_eq!(reload(&second).name, "12:05");
    let dir = openlab_engine::persist::backups_dir(&env.show_path()).unwrap();
    assert_eq!(names(&dir), vec![backup_file_name(t + 330_000)]);
}

#[test]
fn failed_backup_is_a_warning_not_a_failed_save() {
    let env = env();
    let ws = renamed("A");
    save_workspace(&env.dirs, &env.show_path(), &ws, 1).unwrap();
    // Make the backup folder impossible to create: a file where the folder should be.
    let blocker = openlab_engine::persist::backups_dir(&env.show_path()).unwrap();
    fs::create_dir_all(blocker.parent().unwrap()).unwrap();
    fs::write(&blocker, b"in the way").unwrap();
    let report = save_workspace(&env.dirs, &env.show_path(), &renamed("B"), 2).unwrap();
    assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
    assert!(report.warnings[0].contains("backup failed"));
    assert_eq!(reload(&env.show_path()).name, "B");
}

#[test]
fn manual_save_removes_the_recovery_file() {
    let env = env();
    let ws = renamed("A");
    let recovery =
        openlab_engine::persist::write_recovery(&env.dirs, &ws, Some(&env.show_path())).unwrap();
    assert!(recovery.exists());
    save_workspace(&env.dirs, &env.show_path(), &ws, 1).unwrap();
    assert!(!recovery.exists());
}

#[test]
fn writer_thread_saves_and_autosaves() {
    let env = env();
    let writer = SaveWriter::spawn(env.dirs.clone()).unwrap();
    let ws = renamed("W");
    let saved = writer
        .save(ws.clone(), env.show_path(), 1000, at_rev(1))
        .recv()
        .unwrap()
        .unwrap();
    assert!(saved.warnings.is_empty());
    assert_eq!(reload(&env.show_path()), ws);

    let path = writer
        .autosave(renamed("W2"), Some(env.show_path()), at_rev(2), 3000)
        .recv()
        .unwrap()
        .unwrap()
        .unwrap()
        .path;
    assert_eq!(path, env.dirs.recovery_path(ws.id, Some(&env.show_path())));
    assert_eq!(reload(&path).name, "W2");

    // A failing job reports on its own channel and the writer carries on.
    let bad = env.root.path().join("nope/x.openlab");
    assert!(
        writer
            .save(ws.clone(), bad, 1, at_rev(3))
            .recv()
            .unwrap()
            .is_err()
    );
    assert!(
        writer
            .save(ws, env.show_path(), 2, at_rev(3))
            .recv()
            .unwrap()
            .is_ok()
    );
}
