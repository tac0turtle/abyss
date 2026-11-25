//! What `Themes` reads and writes: nothing at startup, and the colourway
//! file only when the user picks.

use std::fs;
use std::path::{Path, PathBuf};

use gpui::TestAppContext;

use super::colourway::{self, Saved};
use super::{Colourway, Themes};

/// A trusted parent (standing in for Application Support) and the app's
/// directory in it, not created yet.
fn new_install() -> (tempfile::TempDir, PathBuf) {
    let parent = tempfile::tempdir().unwrap();
    let app = parent.path().join("dev.abyss");
    (parent, app)
}

fn init(app: &Path, cx: &mut TestAppContext) -> Colourway {
    cx.update(|cx| {
        Themes::init_in(app, cx);
        Themes::colourway(cx)
    })
}

fn saved(app: &Path) -> Saved {
    colourway::load(&colourway::path_in(app))
}

#[gpui::test]
fn startup_shows_ultramarine_and_writes_nothing(cx: &mut TestAppContext) {
    let (_parent, app) = new_install();
    assert_eq!(init(&app, cx), Colourway::Ultramarine);
    cx.run_until_parked();
    assert!(!app.exists(), "nothing created");
}

/// A damaged file, or one that can't be read, means the default and is
/// left alone until the user picks.
#[gpui::test]
fn an_unreadable_or_invalid_file_means_the_default_unwritten(cx: &mut TestAppContext) {
    let (parent, app) = new_install();
    fs::create_dir(&app).unwrap();
    let path = colourway::path_in(&app);
    fs::create_dir(&path).unwrap();
    assert_eq!(init(&app, cx), Colourway::DEFAULT);
    assert!(path.is_dir(), "a read error is not rewritten");
    fs::remove_dir(&path).unwrap();
    // A rename would replace this link, so it shows any write.
    std::os::unix::fs::symlink(parent.path().join("nowhere"), &path).unwrap();
    assert_eq!(init(&app, cx), Colourway::DEFAULT);
    assert!(path.symlink_metadata().unwrap().file_type().is_symlink());
    fs::remove_file(&path).unwrap();
    fs::write(&path, "abyss-colourway 1\nneon\n").unwrap();
    assert_eq!(init(&app, cx), Colourway::DEFAULT);
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "abyss-colourway 1\nneon\n"
    );
}

/// The saved colourway comes back at the next launch.
#[gpui::test]
fn the_saved_colourway_loads_back(cx: &mut TestAppContext) {
    let (_parent, app) = new_install();
    for colourway in Colourway::ALL {
        colourway::save(&colourway::path_in(&app), colourway).unwrap();
        assert_eq!(init(&app, cx), colourway);
    }
}

/// Picking writes the file; picking what is showing writes nothing.
#[gpui::test]
fn picking_saves_the_colourway(cx: &mut TestAppContext) {
    let (_parent, app) = new_install();
    assert_eq!(init(&app, cx), Colourway::Ultramarine);
    cx.update(|cx| Themes::set_colourway(Colourway::Ultramarine, cx));
    cx.run_until_parked();
    assert!(!app.exists(), "no change, no write");
    cx.update(|cx| Themes::set_colourway(Colourway::Sky, cx));
    cx.run_until_parked();
    assert_eq!(saved(&app), Saved::Chosen(Colourway::Sky));
    assert_eq!(
        fs::read_dir(&app).unwrap().count(),
        1,
        "only the colourway file"
    );
}

/// Changes made faster than they save land on disk in the order made.
#[gpui::test]
fn the_last_choice_is_the_one_on_disk(cx: &mut TestAppContext) {
    let (_parent, app) = new_install();
    init(&app, cx);
    cx.update(|cx| {
        Themes::set_colourway(Colourway::Sky, cx);
        Themes::set_colourway(Colourway::Ultramarine, cx);
        Themes::set_colourway(Colourway::Sky, cx);
        Themes::set_colourway(Colourway::Ultramarine, cx);
    });
    cx.run_until_parked();
    assert_eq!(saved(&app), Saved::Chosen(Colourway::Ultramarine));
}
