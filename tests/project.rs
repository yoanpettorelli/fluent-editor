//! Integration tests for project discovery, editing and safe saving,
//! exercised against real temporary directories on disk.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use fluent_editor::catalog::{EntryKey, PatternPart};
use fluent_editor::project::Project;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "fluent-editor-test-{}-{}-{name}",
            std::process::id(),
            n
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn write(&self, rel: &str, contents: &str) {
        let path = self.0.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, contents).unwrap();
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.0.join(rel)).unwrap()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn value_part(text: &str) -> Vec<(PatternPart, String)> {
    vec![(PatternPart::Value, text.to_string())]
}

#[test]
fn detects_locales_container_layout() {
    let tmp = TempDir::new("container");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\nbye = Bye\n");
    tmp.write("locales/en-US/browser/menu.ftl", "file = File\n");
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\n");
    tmp.write("locales/fr/browser/menu.ftl", "file = Fichier\n");

    let project = Project::open(&tmp.0).unwrap();
    assert_eq!(project.source_locale(), "en-US");
    assert_eq!(project.locale_codes(), vec!["en-US", "fr"]);
    assert_eq!(
        project.all_relative_files(),
        vec![PathBuf::from("app.ftl"), PathBuf::from("browser/menu.ftl")]
    );
    let progress = project.progress("fr", None);
    assert_eq!(progress.total, 3);
    assert_eq!(progress.translated, 2);
    assert_eq!(progress.missing, 1);
    assert_eq!(progress.percent(), 67);
}

#[test]
fn detects_root_level_layout_and_l10n_container() {
    let tmp = TempDir::new("rootlevel");
    tmp.write("en-US/app.ftl", "hello = Hello\n");
    tmp.write("de/app.ftl", "hello = Hallo\n");
    let project = Project::open(&tmp.0).unwrap();
    assert_eq!(project.locale_codes(), vec!["de", "en-US"]);
    assert_eq!(project.source_locale(), "en-US");

    let tmp2 = TempDir::new("l10n");
    tmp2.write("l10n/en/app.ftl", "hello = Hello\n");
    tmp2.write("l10n/fr/app.ftl", "hello = Bonjour\n");
    let project2 = Project::open(&tmp2.0).unwrap();
    assert_eq!(project2.source_locale(), "en");
    assert_eq!(project2.locales_root(), tmp2.0.join("l10n").as_path());
}

#[test]
fn detects_single_locale_root() {
    let tmp = TempDir::new("single");
    tmp.write("en-US/app.ftl", "hello = Hello\n");
    let project = Project::open(&tmp.0.join("en-US")).unwrap();
    assert_eq!(project.locale_codes(), vec!["en-US"]);
    assert_eq!(project.source_locale(), "en-US");
}

#[test]
fn empty_directory_is_an_error() {
    let tmp = TempDir::new("empty");
    let err = Project::open(&tmp.0).unwrap_err();
    assert!(err.to_string().contains("No Fluent catalogs"), "{err}");
}

#[test]
fn create_language_writes_full_structure() {
    let tmp = TempDir::new("create-lang");
    tmp.write(
        "locales/en-US/app.ftl",
        "# Greeting shown on home\nhello = Hello { $name }\n\nitems = { $count ->\n    [one] One item\n   *[other] { $count } items\n}\n",
    );
    let mut project = Project::open(&tmp.0).unwrap();
    let code = project.create_language("fr").unwrap();
    assert_eq!(code, "fr");

    let written = tmp.read("locales/fr/app.ftl");
    assert!(written.contains("# Greeting shown on home"), "{written}");
    assert!(written.contains("hello = Hello { $name }"), "{written}");
    assert!(written.contains("[one] One item"), "{written}");

    // Copied source text counts as not yet translated.
    let progress = project.progress("fr", None);
    assert_eq!(progress.total, 2);
    assert_eq!(progress.translated, 0);
    assert_eq!(progress.missing, 2);
    assert!(!project.is_dirty());

    // Translating one copied entry clears its copy status.
    let key = EntryKey::message("hello");
    project
        .apply_edit(
            "fr",
            Path::new("app.ftl"),
            &key,
            &value_part("Bonjour { $name }"),
        )
        .unwrap();
    let progress = project.progress("fr", None);
    assert_eq!(progress.translated, 1);
    assert_eq!(progress.missing, 1);

    // Rejections.
    assert!(project.create_language("fr").is_err());
    assert!(project.create_language("../evil").is_err());
    assert!(project.create_language("f").is_err());
}

#[test]
fn edit_and_save_preserves_untouched_content_and_junk() {
    let tmp = TempDir::new("preserve");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\nbye = Bye\n");
    tmp.write(
        "locales/fr/app.ftl",
        "# keep this comment\nhello=Bonjour\n\ng@rbage section\n\nbye    =    Au revoir\n",
    );
    let mut project = Project::open(&tmp.0).unwrap();
    project
        .apply_edit(
            "fr",
            Path::new("app.ftl"),
            &EntryKey::message("hello"),
            &value_part("Salut"),
        )
        .unwrap();
    let report = project.save_all();
    assert!(report.is_clean(), "{:?}", report.problems);
    assert_eq!(report.saved.len(), 1);
    assert!(!project.is_dirty());

    let written = tmp.read("locales/fr/app.ftl");
    assert!(written.contains("# keep this comment\n"), "{written:?}");
    assert!(written.contains("g@rbage section"), "{written:?}");
    assert!(written.contains("bye    =    Au revoir"), "{written:?}");
    assert!(written.contains("hello = Salut"), "{written:?}");

    // No atomic-write temp files left behind.
    let fr_dir = tmp.0.join("locales/fr");
    for entry in fs::read_dir(&fr_dir).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        assert!(!name.contains("fluent-editor-"), "temp file leaked: {name}");
    }

    // Reloading sees the saved translation.
    let reloaded = Project::open(&tmp.0).unwrap();
    let file = reloaded.file_for("fr", Path::new("app.ftl")).unwrap();
    let entry = file.get_entry(&EntryKey::message("hello")).unwrap();
    let parts = fluent_editor::catalog::entry_parts(entry);
    assert_eq!(fluent_editor::catalog::pattern_to_text(parts[0].1), "Salut");
}

#[test]
fn save_refuses_to_overwrite_external_changes() {
    let tmp = TempDir::new("conflict");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\n");
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\n");
    let mut project = Project::open(&tmp.0).unwrap();
    project
        .apply_edit(
            "fr",
            Path::new("app.ftl"),
            &EntryKey::message("hello"),
            &value_part("Salut"),
        )
        .unwrap();
    // Someone else edits the file on disk in the meantime.
    tmp.write("locales/fr/app.ftl", "hello = External edit\n");

    let report = project.save_all();
    assert_eq!(report.problems.len(), 1);
    assert!(report.problems[0].conflict);
    assert!(report.saved.is_empty());
    // The external edit is intact.
    assert_eq!(tmp.read("locales/fr/app.ftl"), "hello = External edit\n");
}

#[test]
fn sync_file_adds_missing_messages_in_order() {
    let tmp = TempDir::new("sync");
    tmp.write(
        "locales/en-US/app.ftl",
        "first = First\nsecond = Second\nthird = Third\n",
    );
    tmp.write("locales/fr/app.ftl", "first = Premier\nthird = Troisième\n");
    let mut project = Project::open(&tmp.0).unwrap();
    let added = project.sync_file("fr", Path::new("app.ftl")).unwrap();
    assert_eq!(added, 1);
    let file = project.file_for("fr", Path::new("app.ftl")).unwrap();
    assert_eq!(
        file.entry_keys(),
        vec![
            EntryKey::message("first"),
            EntryKey::message("second"),
            EntryKey::message("third")
        ]
    );
    // Synced-but-untranslated counts as missing, not translated.
    let progress = project.progress("fr", None);
    assert_eq!(progress.translated, 2);
    assert_eq!(progress.missing, 1);
    let report = project.save_all();
    assert!(report.is_clean(), "{:?}", report.problems);
}

#[test]
fn editing_creates_missing_target_file() {
    let tmp = TempDir::new("create-file");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\n");
    tmp.write("locales/en-US/menu.ftl", "file = File\nedit = Edit\n");
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\n");
    let mut project = Project::open(&tmp.0).unwrap();
    project
        .apply_edit(
            "fr",
            Path::new("menu.ftl"),
            &EntryKey::message("file"),
            &value_part("Fichier"),
        )
        .unwrap();
    let report = project.save_all();
    assert!(report.is_clean(), "{:?}", report.problems);
    let written = tmp.read("locales/fr/menu.ftl");
    assert!(written.contains("file = Fichier"), "{written}");
    // The rest of the source structure was created alongside.
    assert!(written.contains("edit = Edit"), "{written}");
    let progress = project.progress("fr", Some(Path::new("menu.ftl")));
    assert_eq!(progress.translated, 1);
    assert_eq!(progress.missing, 1);
}

#[test]
fn clearing_a_translation_removes_it_on_save() {
    let tmp = TempDir::new("clear");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\nbye = Bye\n");
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\nbye = Au revoir\n");
    let mut project = Project::open(&tmp.0).unwrap();
    project
        .apply_edit(
            "fr",
            Path::new("app.ftl"),
            &EntryKey::message("hello"),
            &value_part(""),
        )
        .unwrap();
    let report = project.save_all();
    assert!(report.is_clean(), "{:?}", report.problems);
    let written = tmp.read("locales/fr/app.ftl");
    assert!(!written.contains("Bonjour"), "{written}");
    assert!(written.contains("bye = Au revoir"), "{written}");
    let progress = project.progress("fr", None);
    assert_eq!(progress.missing, 1);
    assert_eq!(progress.translated, 1);
}

#[test]
fn progress_counts_invalid_translations() {
    let tmp = TempDir::new("invalid");
    tmp.write(
        "locales/en-US/app.ftl",
        "welcome = Welcome, { $name }!\nbye = Bye\n",
    );
    tmp.write(
        "locales/fr/app.ftl",
        "welcome = Bienvenue !\nbye = Au revoir\n",
    );
    let project = Project::open(&tmp.0).unwrap();
    let progress = project.progress("fr", None);
    assert_eq!(progress.total, 2);
    assert_eq!(progress.invalid, 1);
    assert_eq!(progress.translated, 1);
}

#[test]
fn source_locale_is_remembered_across_reopen() {
    let tmp = TempDir::new("source-remembered");
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\n");
    tmp.write("locales/de/app.ftl", "hello = Hallo\n");
    // No English locale: the heuristic suggestion is the first code (de).
    let mut project = Project::open(&tmp.0).unwrap();
    assert_eq!(project.source_locale(), "de");
    assert!(!project.has_saved_source_locale());

    project.set_source_locale("fr").unwrap();
    assert!(project.has_saved_source_locale());
    // Persisted separately from the catalogs, at the project root.
    assert_eq!(
        tmp.read(".fluent-editor/project.meta"),
        "source_locale\tfr\n"
    );

    // Reopening restores the remembered choice instead of the heuristic.
    let reopened = Project::open(&tmp.0).unwrap();
    assert_eq!(reopened.source_locale(), "fr");
    assert!(reopened.has_saved_source_locale());
}

#[test]
fn stale_or_malformed_saved_source_locale_falls_back_to_heuristic() {
    let tmp = TempDir::new("source-stale");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\n");
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\n");

    // Remembered locale no longer exists in the project.
    tmp.write(".fluent-editor/project.meta", "source_locale\txx\n");
    let project = Project::open(&tmp.0).unwrap();
    assert_eq!(project.source_locale(), "en-US");
    assert!(!project.has_saved_source_locale());

    // Garbage preference file must never make the project unopenable.
    tmp.write(
        ".fluent-editor/project.meta",
        "this is not a preference\n\x00junk",
    );
    let project = Project::open(&tmp.0).unwrap();
    assert_eq!(project.source_locale(), "en-US");
    assert!(!project.has_saved_source_locale());
}

#[test]
fn switching_source_locale_reworks_progress() {
    let tmp = TempDir::new("source-switch");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\n");
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\n");
    let mut project = Project::open(&tmp.0).unwrap();
    assert_eq!(project.progress("fr", None).translated, 1);
    project.set_source_locale("fr").unwrap();
    // Now en-US is the target; its text differs from the (French) source.
    let progress = project.progress("en-US", None);
    assert_eq!(progress.translated, 1);
    assert!(project.set_source_locale("xx").is_err());
}
