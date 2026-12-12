//! Integration tests for project discovery, editing and safe saving,
//! exercised against real temporary directories on disk.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use fluent_editor::catalog::{EntryKey, PatternPart};
use fluent_editor::project::{
    Project, TableSort, TranslationStatus, filter_table_rows, sort_table_rows,
};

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

fn status_of(project: &Project, locale: &str, rel: &str, id: &str) -> TranslationStatus {
    let key = EntryKey::message(id);
    let rel = Path::new(rel);
    let source = project
        .source_file(rel)
        .and_then(|f| f.get_entry(&key))
        .expect("source entry")
        .clone();
    project.translation_status(locale, rel, &source, &key)
}

#[test]
fn approval_lifecycle_translated_approved_needs_review() {
    let tmp = TempDir::new("approve-lifecycle");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\nbye = Bye\n");
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\nbye = Au revoir\n");
    let mut project = Project::open(&tmp.0).unwrap();
    let rel = Path::new("app.ftl");
    let hello = EntryKey::message("hello");

    assert_eq!(
        status_of(&project, "fr", "app.ftl", "hello"),
        TranslationStatus::Translated
    );
    let progress = project.progress("fr", None);
    assert_eq!(progress.translated, 2);
    assert_eq!(progress.approved, 0);
    assert_eq!(progress.unapproved(), 2);
    assert_eq!(progress.approval_percent(), 0);

    project.approve("fr", rel, &hello).unwrap();
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "hello"),
        TranslationStatus::Approved
    );
    let progress = project.progress("fr", None);
    // Approval never lowers coverage: translated still counts it.
    assert_eq!(progress.translated, 2);
    assert_eq!(progress.approved, 1);
    assert_eq!(progress.unapproved(), 1);
    assert_eq!(progress.approval_percent(), 50);
    assert_eq!(progress.percent(), 100);

    // Editing the approved translation invalidates the approval.
    project
        .apply_edit("fr", rel, &hello, &value_part("Salut"))
        .unwrap();
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "hello"),
        TranslationStatus::NeedsReview
    );
    let progress = project.progress("fr", None);
    assert_eq!(progress.needs_review, 1);
    assert_eq!(progress.approved, 0);
    assert_eq!(progress.translated, 2);

    // Restoring the exact approved text makes the approval current again.
    project
        .apply_edit("fr", rel, &hello, &value_part("Bonjour"))
        .unwrap();
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "hello"),
        TranslationStatus::Approved
    );

    // Revoking drops back to plain Translated.
    project.revoke_approval("fr", rel, &hello).unwrap();
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "hello"),
        TranslationStatus::Translated
    );
    // Revoking again is a no-op success.
    project.revoke_approval("fr", rel, &hello).unwrap();
}

#[test]
fn approval_persists_separately_from_catalog_across_reopen() {
    let tmp = TempDir::new("approve-persist");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\n");
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\n");
    let catalog_before = tmp.read("locales/fr/app.ftl");

    let mut project = Project::open(&tmp.0).unwrap();
    project
        .approve("fr", Path::new("app.ftl"), &EntryKey::message("hello"))
        .unwrap();
    // The catalog itself is untouched by approval…
    assert_eq!(tmp.read("locales/fr/app.ftl"), catalog_before);
    // …the record lives in the sibling per-catalog JSON file.
    let json = tmp.read("locales/fr/app.approvals.json");
    assert!(json.contains("\"hello\""), "{json}");
    assert!(json.contains("\"translation_hash\""), "{json}");
    assert!(!project.is_dirty(), "approval was saved immediately");

    let reopened = Project::open(&tmp.0).unwrap();
    assert_eq!(
        status_of(&reopened, "fr", "app.ftl", "hello"),
        TranslationStatus::Approved
    );
}

#[test]
fn source_edit_after_approval_needs_review_after_reopen() {
    let tmp = TempDir::new("approve-source-changed");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\n");
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\n");
    let mut project = Project::open(&tmp.0).unwrap();
    project
        .approve("fr", Path::new("app.ftl"), &EntryKey::message("hello"))
        .unwrap();

    // Someone edits the source wording behind the approver's back.
    tmp.write("locales/en-US/app.ftl", "hello = Hello there\n");
    let reopened = Project::open(&tmp.0).unwrap();
    assert_eq!(
        status_of(&reopened, "fr", "app.ftl", "hello"),
        TranslationStatus::NeedsReview
    );
}

#[test]
fn cannot_approve_missing_invalid_or_source() {
    let tmp = TempDir::new("approve-rejections");
    tmp.write(
        "locales/en-US/app.ftl",
        "welcome = Welcome, { $name }!\nbye = Bye\n",
    );
    // welcome is invalid (dropped placeholder); bye is missing entirely.
    tmp.write("locales/fr/app.ftl", "welcome = Bienvenue !\n");
    let mut project = Project::open(&tmp.0).unwrap();
    let rel = Path::new("app.ftl");
    assert!(
        project
            .approve("fr", rel, &EntryKey::message("welcome"))
            .is_err()
    );
    assert!(
        project
            .approve("fr", rel, &EntryKey::message("bye"))
            .is_err()
    );
    assert!(
        project
            .approve("en-US", rel, &EntryKey::message("welcome"))
            .is_err()
    );
    assert!(
        project
            .approve("fr", rel, &EntryKey::message("nope"))
            .is_err()
    );

    // Clearing an approved translation reports Missing, not Approved.
    tmp.write("locales/fr/app.ftl", "bye = Au revoir\n");
    let mut project = Project::open(&tmp.0).unwrap();
    let bye = EntryKey::message("bye");
    project.approve("fr", rel, &bye).unwrap();
    project
        .apply_edit("fr", rel, &bye, &value_part(""))
        .unwrap();
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "bye"),
        TranslationStatus::Missing
    );
}

#[test]
fn dashboard_stats_per_locale_and_file() {
    let tmp = TempDir::new("dashboard-stats");
    tmp.write(
        "locales/en-US/app.ftl",
        "welcome = Welcome, { $name }!\nbye = Bye\n",
    );
    tmp.write("locales/en-US/menu.ftl", "file = File\n");
    tmp.write(
        "locales/fr/app.ftl",
        "welcome = Bienvenue, { $name } !\nbye = Au revoir\n",
    );
    tmp.write("locales/fr/menu.ftl", "file = Fichier\n");
    tmp.write(
        "locales/de/app.ftl",
        "welcome = Willkommen !\nbye = Tschüss\n",
    );
    let mut project = Project::open(&tmp.0).unwrap();
    project
        .approve("fr", Path::new("app.ftl"), &EntryKey::message("welcome"))
        .unwrap();

    let by_locale = project.stats_by_locale();
    assert_eq!(by_locale.len(), 3);
    let fr = by_locale.iter().find(|s| s.locale == "fr").unwrap();
    assert!(!fr.is_source);
    assert_eq!(fr.progress.total, 3);
    assert_eq!(fr.progress.translated, 3);
    assert_eq!(fr.progress.approved, 1);
    let de = by_locale.iter().find(|s| s.locale == "de").unwrap();
    assert_eq!(de.progress.invalid, 1);
    assert_eq!(de.progress.missing, 1);
    assert_eq!(de.progress.translated, 1);
    let en = by_locale.iter().find(|s| s.is_source).unwrap();
    assert_eq!(en.locale, "en-US");
    assert_eq!(en.progress.approved, 0);
    assert_eq!(en.progress.translated, 3);

    let fr_files = project.stats_by_file("fr");
    assert_eq!(fr_files.len(), 2);
    let app = fr_files
        .iter()
        .find(|f| f.relative_path == Path::new("app.ftl"))
        .unwrap();
    assert_eq!(app.progress.approved, 1);
    assert_eq!(app.progress.total, 2);
    let menu = fr_files
        .iter()
        .find(|f| f.relative_path == Path::new("menu.ftl"))
        .unwrap();
    assert_eq!(menu.progress.translated, 1);
    assert_eq!(menu.progress.approved, 0);

    assert!(project.stats_by_file("xx").is_empty());
}

#[test]
fn new_language_starts_untranslated_and_stays_that_way_after_reopen() {
    let tmp = TempDir::new("create-untranslated");
    tmp.write(
        "locales/en-US/app.ftl",
        "hello = Hello { $name }\nbye = Bye\n-brand-name = Aurora\n",
    );
    let mut project = Project::open(&tmp.0).unwrap();
    project.create_language("fr").unwrap();

    // The scaffolded catalogs contain the source text…
    assert!(tmp.read("locales/fr/app.ftl").contains("hello = Hello"));
    // …but count as fully untranslated, in this session…
    let progress = project.progress("fr", None);
    assert_eq!(progress.total, 2);
    assert_eq!(progress.translated, 0);
    assert_eq!(progress.missing, 2);
    assert!(!project.is_dirty(), "creation committed catalogs + seeds");
    // …with the seed records persisted outside the catalogs.
    let state = tmp.read(".fluent-editor/state.tsv");
    assert!(state.contains("U\tfr\tapp.ftl\thello\tvalue"), "{state}");

    // …and after a save/reopen cycle (the regression this guards: the
    // in-memory copied tracking used to be lost on reload, making a
    // fresh language suddenly report 100% translated).
    let report = project.save_all();
    assert!(report.is_clean(), "{:?}", report.problems);
    let reopened = Project::open(&tmp.0).unwrap();
    let progress = reopened.progress("fr", None);
    assert_eq!(progress.translated, 0, "{progress:?}");
    assert_eq!(progress.missing, 2);
    assert_eq!(
        status_of(&reopened, "fr", "app.ftl", "hello"),
        TranslationStatus::Missing
    );
}

#[test]
fn translating_one_entry_of_new_language_survives_reopen() {
    let tmp = TempDir::new("create-then-translate");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\nbye = Bye\n");
    let mut project = Project::open(&tmp.0).unwrap();
    project.create_language("fr").unwrap();
    project
        .apply_edit(
            "fr",
            Path::new("app.ftl"),
            &EntryKey::message("hello"),
            &value_part("Bonjour"),
        )
        .unwrap();
    let report = project.save_all();
    assert!(report.is_clean(), "{:?}", report.problems);

    let reopened = Project::open(&tmp.0).unwrap();
    assert_eq!(
        status_of(&reopened, "fr", "app.ftl", "hello"),
        TranslationStatus::Translated
    );
    assert_eq!(
        status_of(&reopened, "fr", "app.ftl", "bye"),
        TranslationStatus::Missing
    );
    let progress = reopened.progress("fr", None);
    assert_eq!(progress.translated, 1);
    assert_eq!(progress.missing, 1);
}

#[test]
fn synced_copies_stay_missing_after_reopen_and_stale_seeds_expire() {
    let tmp = TempDir::new("sync-seeds");
    tmp.write("locales/en-US/app.ftl", "first = First\nsecond = Second\n");
    tmp.write("locales/fr/app.ftl", "first = Premier\n");
    let mut project = Project::open(&tmp.0).unwrap();
    let added = project.sync_file("fr", Path::new("app.ftl")).unwrap();
    assert_eq!(added, 1);
    let report = project.save_all();
    assert!(report.is_clean(), "{:?}", report.problems);

    let reopened = Project::open(&tmp.0).unwrap();
    assert_eq!(
        status_of(&reopened, "fr", "app.ftl", "second"),
        TranslationStatus::Missing
    );

    // If the copied text is later edited outside the editor, the stale
    // seed must not mask the real translation on the next open.
    tmp.write("locales/fr/app.ftl", "first = Premier\nsecond = Deuxième\n");
    let reopened = Project::open(&tmp.0).unwrap();
    assert_eq!(
        status_of(&reopened, "fr", "app.ftl", "second"),
        TranslationStatus::Translated
    );
}

#[test]
fn table_rows_cover_all_locales_with_statuses() {
    let tmp = TempDir::new("table-rows");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\nbye = Bye\n");
    tmp.write(
        "locales/fr/app.ftl",
        "hello = Bonjour\nextra-only = Extra\n",
    );
    tmp.write("locales/de/menu.ftl", "file = Datei\n");
    tmp.write("locales/en-US/menu.ftl", "file = File\n");
    let project = Project::open(&tmp.0).unwrap();
    let locales = vec!["fr".to_string(), "de".to_string()];
    let rows = project.table_rows(Path::new("app.ftl"), &locales);
    let keys: Vec<String> = rows.iter().map(|r| r.key.to_string()).collect();
    assert_eq!(keys, vec!["hello", "bye", "extra-only"]);

    let hello = &rows[0];
    assert_eq!(hello.source_text, "Hello");
    assert!(hello.source_has_value);
    assert_eq!(hello.cells["fr"].text, "Bonjour");
    assert_eq!(hello.cells["fr"].status, TranslationStatus::Translated);
    assert_eq!(hello.cells["de"].status, TranslationStatus::Missing);
    assert!(!hello.cells["de"].present);
    assert_eq!(hello.worst_status, TranslationStatus::Missing);

    let bye = &rows[1];
    assert_eq!(bye.cells["fr"].status, TranslationStatus::Missing);

    let extra = &rows[2];
    assert_eq!(extra.source_text, "");
    assert!(!extra.source_has_value);
    assert_eq!(extra.cells["fr"].status, TranslationStatus::Translated);
}

#[test]
fn table_edit_creates_file_and_preserves_attributes() {
    let tmp = TempDir::new("table-edit");
    tmp.write(
        "locales/en-US/app.ftl",
        "msg = Main\n    .title = Title\n    .label = Label\npure =\n    .title = Only Title\nhello = Hello\n",
    );
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\n");
    let mut project = Project::open(&tmp.0).unwrap();
    let rel = Path::new("app.ftl");

    // Attribute-only source entries cannot be edited as a value cell.
    assert!(
        project
            .apply_table_edit("fr", rel, &EntryKey::message("pure"), "Texte")
            .is_err()
    );
    // The source locale itself is read-only in the table.
    assert!(
        project
            .apply_table_edit("en-US", rel, &EntryKey::message("hello"), "Hi")
            .is_err()
    );

    // Editing a value cell in a locale without the file creates it.
    project
        .apply_table_edit("fr", rel, &EntryKey::message("hello"), "Salut")
        .unwrap();
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "hello"),
        TranslationStatus::Translated
    );

    // Translate msg fully via the detailed path, then edit just its
    // value through the table — attributes must be preserved.
    project
        .apply_edit(
            "fr",
            rel,
            &EntryKey::message("msg"),
            &[
                (PatternPart::Value, "Texte".to_string()),
                (
                    PatternPart::Attribute("title".to_string()),
                    "Titre".to_string(),
                ),
                (
                    PatternPart::Attribute("label".to_string()),
                    "Étiquette".to_string(),
                ),
            ],
        )
        .unwrap();
    project
        .apply_table_edit("fr", rel, &EntryKey::message("msg"), "Autre texte")
        .unwrap();
    let file = project.file_for("fr", rel).unwrap();
    let entry = file.get_entry(&EntryKey::message("msg")).unwrap();
    let texts: Vec<String> = fluent_editor::catalog::entry_parts(entry)
        .iter()
        .map(|(part, p)| {
            format!(
                "{}={}",
                part.label(),
                fluent_editor::catalog::pattern_to_text(p)
            )
        })
        .collect();
    assert!(
        texts.contains(&"value=Autre texte".to_string()),
        "{texts:?}"
    );
    assert!(texts.contains(&".title=Titre".to_string()), "{texts:?}");
    assert!(texts.contains(&".label=Étiquette".to_string()), "{texts:?}");

    // Clearing a cell clears the translation (entry removed: no attrs).
    project
        .apply_table_edit("fr", rel, &EntryKey::message("hello"), "")
        .unwrap();
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "hello"),
        TranslationStatus::Missing
    );
}

#[test]
fn table_filtering_and_sorting() {
    let tmp = TempDir::new("table-filter");
    tmp.write(
        "locales/en-US/app.ftl",
        "welcome = Welcome, { $name }!\nbye = Bye\nhello = Hello\n",
    );
    // welcome is invalid in fr (dropped placeholder).
    tmp.write(
        "locales/fr/app.ftl",
        "welcome = Bienvenue !\nhello = Bonjour\n",
    );
    let mut project = Project::open(&tmp.0).unwrap();
    project
        .approve("fr", Path::new("app.ftl"), &EntryKey::message("hello"))
        .unwrap();
    let locales = vec!["fr".to_string()];
    let rows = project.table_rows(Path::new("app.ftl"), &locales);
    assert_eq!(rows.len(), 3);

    // Query matches cell text, key, and source text case-insensitively.
    let by_cell = filter_table_rows(&rows, "bonjour", None, &locales);
    assert_eq!(by_cell.len(), 1);
    assert_eq!(by_cell[0].key.id, "hello");
    let by_key = filter_table_rows(&rows, "BYE", None, &locales);
    assert_eq!(by_key.len(), 1);
    assert_eq!(by_key[0].key.id, "bye");

    // Status filter matches any considered cell.
    let approved = filter_table_rows(&rows, "", Some(TranslationStatus::Approved), &locales);
    assert_eq!(approved.len(), 1);
    assert_eq!(approved[0].key.id, "hello");
    let invalid = filter_table_rows(&rows, "", Some(TranslationStatus::Invalid), &locales);
    assert_eq!(invalid.len(), 1);
    assert_eq!(invalid[0].key.id, "welcome");
    let missing = filter_table_rows(&rows, "", Some(TranslationStatus::Missing), &locales);
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].key.id, "bye");

    // Sorting: keys and worst-status-first (invalid welcome wins).
    let mut sorted = rows.clone();
    sort_table_rows(&mut sorted, TableSort::KeyDesc);
    let key_ids: Vec<&str> = sorted.iter().map(|r| r.key.id.as_str()).collect();
    assert_eq!(key_ids, vec!["welcome", "hello", "bye"]);

    sort_table_rows(&mut sorted, TableSort::StatusWorstFirst);
    let status_ids: Vec<&str> = sorted.iter().map(|r| r.key.id.as_str()).collect();
    assert_eq!(status_ids, vec!["welcome", "bye", "hello"]);

    sort_table_rows(&mut sorted, TableSort::SourceAsc);
    let source_ids: Vec<&str> = sorted.iter().map(|r| r.key.id.as_str()).collect();
    assert_eq!(source_ids, vec!["bye", "hello", "welcome"]);
}

#[test]
fn identical_translation_is_missing_until_explicitly_approved() {
    let tmp = TempDir::new("identical-unapproved");
    tmp.write(
        "locales/en-US/app.ftl",
        "hello = Hello\nbye = Bye\n-brand-name = Aurora\n",
    );
    // hello is byte-identical to the source (e.g. copied by some other
    // tool); bye is genuinely translated.
    tmp.write(
        "locales/fr/app.ftl",
        "hello = Hello\nbye = Au revoir\n-brand-name = Aurora\n",
    );
    let mut project = Project::open(&tmp.0).unwrap();
    let rel = Path::new("app.ftl");
    let hello = EntryKey::message("hello");

    assert!(project.is_identical_to_source("fr", rel, &hello));
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "hello"),
        TranslationStatus::Missing
    );
    let progress = project.progress("fr", None);
    assert_eq!(progress.total, 2, "terms stay out of progress");
    assert_eq!(progress.translated, 1);
    assert_eq!(progress.missing, 1);

    // The table model agrees.
    let rows = project.table_rows(rel, &["fr".to_string()]);
    let cell = &rows.iter().find(|r| r.key == hello).unwrap().cells["fr"];
    assert_eq!(cell.status, TranslationStatus::Missing);
    assert!(cell.present);

    // Explicit approval is what makes identical text count as done.
    project.approve("fr", rel, &hello).unwrap();
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "hello"),
        TranslationStatus::Approved
    );
    let progress = project.progress("fr", None);
    assert_eq!(progress.translated, 2);
    assert_eq!(progress.approved, 1);
    assert_eq!(progress.missing, 0);

    // Revoking returns it to untranslated-identical.
    project.revoke_approval("fr", rel, &hello).unwrap();
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "hello"),
        TranslationStatus::Missing
    );
}

#[test]
fn identical_term_stays_translated_and_partial_identity_translates() {
    let tmp = TempDir::new("identical-terms");
    tmp.write(
        "locales/en-US/app.ftl",
        "-brand-name = Aurora\nmsg = Main\n    .title = Title\n",
    );
    // Term identical by design; msg has an identical value but a
    // translated attribute, so the entry as a whole is translated.
    tmp.write(
        "locales/fr/app.ftl",
        "-brand-name = Aurora\nmsg = Main\n    .title = Titre\n",
    );
    let project = Project::open(&tmp.0).unwrap();
    let rel = Path::new("app.ftl");

    let term_key = EntryKey::term("brand-name");
    let source_term = project
        .source_file(rel)
        .and_then(|f| f.get_entry(&term_key))
        .unwrap()
        .clone();
    assert_eq!(
        project.translation_status("fr", rel, &source_term, &term_key),
        TranslationStatus::Translated
    );

    assert!(!project.is_identical_to_source("fr", rel, &EntryKey::message("msg")));
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "msg"),
        TranslationStatus::Translated
    );
}

#[test]
fn editing_approved_translation_to_source_text_needs_review_then_missing() {
    let tmp = TempDir::new("identical-after-approval");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\n");
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\n");
    let mut project = Project::open(&tmp.0).unwrap();
    let rel = Path::new("app.ftl");
    let hello = EntryKey::message("hello");
    project.approve("fr", rel, &hello).unwrap();

    // Replacing the approved translation with the source text: the
    // approval is stale (Needs Review wins over identical-Missing).
    project
        .apply_edit("fr", rel, &hello, &value_part("Hello"))
        .unwrap();
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "hello"),
        TranslationStatus::NeedsReview
    );

    // Without an approval record, identical text is simply untranslated.
    project.revoke_approval("fr", rel, &hello).unwrap();
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "hello"),
        TranslationStatus::Missing
    );
}

#[test]
fn approvals_are_written_per_language_and_catalog_as_git_friendly_json() {
    let tmp = TempDir::new("approvals-json");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\nbye = Bye\n");
    tmp.write("locales/en-US/browser/menu.ftl", "file = File\n");
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\nbye = Au revoir\n");
    tmp.write("locales/fr/browser/menu.ftl", "file = Fichier\n");
    tmp.write("locales/de/app.ftl", "hello = Hallo\nbye = Tschüss\n");
    let mut project = Project::open(&tmp.0).unwrap();

    // Approve in non-sorted order across two catalogs and two locales.
    project
        .approve("fr", Path::new("app.ftl"), &EntryKey::message("hello"))
        .unwrap();
    project
        .approve("fr", Path::new("app.ftl"), &EntryKey::message("bye"))
        .unwrap();
    project
        .approve(
            "fr",
            Path::new("browser/menu.ftl"),
            &EntryKey::message("file"),
        )
        .unwrap();
    project
        .approve("de", Path::new("app.ftl"), &EntryKey::message("hello"))
        .unwrap();

    // One JSON file per (language, catalog), next to its catalog.
    let fr_app = tmp.read("locales/fr/app.approvals.json");
    let fr_menu = tmp.read("locales/fr/browser/menu.approvals.json");
    let de_app = tmp.read("locales/de/app.approvals.json");
    assert!(fr_app.contains("\"locale\": \"fr\""), "{fr_app}");
    assert!(fr_app.contains("\"catalog\": \"app.ftl\""), "{fr_app}");
    assert!(fr_app.contains("\"source_locale\": \"en-US\""), "{fr_app}");
    assert!(
        fr_menu.contains("\"catalog\": \"browser/menu.ftl\""),
        "{fr_menu}"
    );
    assert!(
        !de_app.contains("bye"),
        "de app approvals only for hello: {de_app}"
    );
    // No approvals file for the de menu catalog (never approved there).
    assert!(
        !tmp.0
            .join("locales/de/browser/menu.approvals.json")
            .exists()
    );

    // Deterministic and Git-friendly: sorted ids, trailing newline, no
    // absolute paths or timestamps.
    assert!(fr_app.ends_with("}\n"), "{fr_app}");
    assert!(
        fr_app.find("\"bye\"").unwrap() < fr_app.find("\"hello\"").unwrap(),
        "ids sorted: {fr_app}"
    );
    assert!(
        !fr_app.contains(tmp.0.to_string_lossy().as_ref()),
        "{fr_app}"
    );

    // Hashes are 16-hex content fingerprints that change with text.
    let hex: Vec<&str> = fr_app
        .split('"')
        .filter(|s| s.len() == 16 && s.chars().all(|c| c.is_ascii_hexdigit()))
        .collect();
    assert_eq!(hex.len(), 4, "{fr_app}");

    // Reopen restores approvals from JSON alone.
    let reopened = Project::open(&tmp.0).unwrap();
    assert_eq!(
        status_of(&reopened, "fr", "app.ftl", "hello"),
        TranslationStatus::Approved
    );
    assert_eq!(
        status_of(&reopened, "fr", "browser/menu.ftl", "file"),
        TranslationStatus::Approved
    );
}

#[test]
fn revoking_last_approval_deletes_the_json_file() {
    let tmp = TempDir::new("approvals-json-revoke");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\nbye = Bye\n");
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\nbye = Au revoir\n");
    let mut project = Project::open(&tmp.0).unwrap();
    let rel = Path::new("app.ftl");
    let json_path = tmp.0.join("locales/fr/app.approvals.json");

    project
        .approve("fr", rel, &EntryKey::message("hello"))
        .unwrap();
    project
        .approve("fr", rel, &EntryKey::message("bye"))
        .unwrap();
    assert!(json_path.exists());

    project
        .revoke_approval("fr", rel, &EntryKey::message("hello"))
        .unwrap();
    assert!(json_path.exists(), "one approval remains");
    assert!(
        !tmp.read("locales/fr/app.approvals.json")
            .contains("\"hello\"")
    );

    project
        .revoke_approval("fr", rel, &EntryKey::message("bye"))
        .unwrap();
    assert!(!json_path.exists(), "empty approval set deletes the file");
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "bye"),
        TranslationStatus::Translated
    );
}

#[test]
fn legacy_tsv_approvals_migrate_to_json() {
    let tmp = TempDir::new("approvals-legacy");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\n");
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\n");

    // Compute the fingerprints the old TSV format would have stored.
    let probe = Project::open(&tmp.0).unwrap();
    let rel = Path::new("app.ftl");
    let key = EntryKey::message("hello");
    let source = probe.source_file(rel).unwrap().get_entry(&key).unwrap();
    let target = probe.file_for("fr", rel).unwrap().get_entry(&key).unwrap();
    let target_hash = fluent_editor::metadata::entry_fingerprint(Some(target));
    let source_hash = fluent_editor::metadata::entry_fingerprint(Some(source));
    drop(probe);

    tmp.write(
        ".fluent-editor/state.tsv",
        &format!("v1\tA\tfr\tapp.ftl\thello\t{target_hash:016x}\t{source_hash:016x}\n"),
    );

    // Migration happens in memory at open; a save writes JSON out.
    let mut project = Project::open(&tmp.0).unwrap();
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "hello"),
        TranslationStatus::Approved
    );
    let report = project.save_all();
    assert!(report.is_clean(), "{:?}", report.problems);
    assert!(report.metadata_saved);
    let json = tmp.read("locales/fr/app.approvals.json");
    assert!(json.contains("\"hello\""), "{json}");
    assert!(json.contains(&format!("{target_hash:016x}")), "{json}");

    // JSON alone (legacy line removed) still yields the approval.
    tmp.write(".fluent-editor/state.tsv", "");
    let reopened = Project::open(&tmp.0).unwrap();
    assert_eq!(
        status_of(&reopened, "fr", "app.ftl", "hello"),
        TranslationStatus::Approved
    );
}

#[test]
fn malformed_approvals_json_is_ignored_not_fatal() {
    let tmp = TempDir::new("approvals-json-malformed");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\n");
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\n");
    tmp.write("locales/fr/app.approvals.json", "{ this is not json !!!");
    let project = Project::open(&tmp.0).unwrap();
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "hello"),
        TranslationStatus::Translated
    );
}

#[test]
fn keep_source_and_approve_makes_identical_text_done() {
    let tmp = TempDir::new("keep-source");
    tmp.write(
        "locales/en-US/app.ftl",
        "hello = Hello\nok = OK\n-brand-name = Aurora\n",
    );
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\n");
    let mut project = Project::open(&tmp.0).unwrap();
    let rel = Path::new("app.ftl");
    let ok = EntryKey::message("ok");

    // Missing entry entirely: keep-source creates it identical + approved.
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "ok"),
        TranslationStatus::Missing
    );
    project.keep_source_and_approve("fr", rel, &ok).unwrap();
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "ok"),
        TranslationStatus::Approved
    );
    assert!(project.is_identical_to_source("fr", rel, &ok));
    let file = project.file_for("fr", rel).unwrap();
    let entry = file.get_entry(&ok).unwrap();
    assert_eq!(
        fluent_editor::catalog::pattern_to_text(fluent_editor::catalog::entry_parts(entry)[0].1),
        "OK"
    );

    // Terms can be kept-and-approved too (identical by design).
    let term = EntryKey::term("brand-name");
    project.keep_source_and_approve("fr", rel, &term).unwrap();
    assert!(project.approval_record("fr", rel, &term).is_some());

    // Persisted: reopening still shows Approved via the JSON record.
    let report = project.save_all();
    assert!(report.is_clean(), "{:?}", report.problems);
    let reopened = Project::open(&tmp.0).unwrap();
    assert_eq!(
        status_of(&reopened, "fr", "app.ftl", "ok"),
        TranslationStatus::Approved
    );

    // Editing the kept text afterwards demotes to Needs Review.
    let mut reopened = reopened;
    reopened
        .apply_edit("fr", rel, &ok, &value_part("D'accord"))
        .unwrap();
    assert_eq!(
        status_of(&reopened, "fr", "app.ftl", "ok"),
        TranslationStatus::NeedsReview
    );
}

#[test]
fn keep_source_overwrites_translation_and_clears_extra_parts() {
    let tmp = TempDir::new("keep-source-overwrite");
    tmp.write("locales/en-US/app.ftl", "msg = Main\n    .title = Title\n");
    tmp.write(
        "locales/fr/app.ftl",
        "msg = Principal\n    .title = Titre\n    .extra = Extra\n",
    );
    let mut project = Project::open(&tmp.0).unwrap();
    let rel = Path::new("app.ftl");
    let msg = EntryKey::message("msg");

    project.keep_source_and_approve("fr", rel, &msg).unwrap();
    assert_eq!(
        status_of(&project, "fr", "app.ftl", "msg"),
        TranslationStatus::Approved
    );
    let file = project.file_for("fr", rel).unwrap();
    let entry = file.get_entry(&msg).unwrap();
    let texts: Vec<String> = fluent_editor::catalog::entry_parts(entry)
        .iter()
        .map(|(part, p)| {
            format!(
                "{}={}",
                part.label(),
                fluent_editor::catalog::pattern_to_text(p)
            )
        })
        .collect();
    assert_eq!(
        texts,
        vec!["value=Main".to_string(), ".title=Title".to_string()],
        "extra target-only part cleared: {texts:?}"
    );
}

#[test]
fn keep_source_and_approve_works_on_seeded_new_language() {
    let tmp = TempDir::new("keep-source-seeded");
    tmp.write("locales/en-US/app.ftl", "ok = OK\nhello = Hello\n");
    let mut project = Project::open(&tmp.0).unwrap();
    project.create_language("es").unwrap();
    let rel = Path::new("app.ftl");

    // Seeded copies are Missing via copied-tracking; keep-source must
    // still succeed (it re-applies the source text, clearing the seed).
    project
        .keep_source_and_approve("es", rel, &EntryKey::message("ok"))
        .unwrap();
    assert_eq!(
        status_of(&project, "es", "app.ftl", "ok"),
        TranslationStatus::Approved
    );
    assert_eq!(
        status_of(&project, "es", "app.ftl", "hello"),
        TranslationStatus::Missing
    );

    project.save_all();
    let reopened = Project::open(&tmp.0).unwrap();
    assert_eq!(
        status_of(&reopened, "es", "app.ftl", "ok"),
        TranslationStatus::Approved
    );
    assert_eq!(
        status_of(&reopened, "es", "app.ftl", "hello"),
        TranslationStatus::Missing
    );
}

#[test]
fn keep_source_and_approve_rejections() {
    let tmp = TempDir::new("keep-source-reject");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\n");
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\n");
    let mut project = Project::open(&tmp.0).unwrap();
    let rel = Path::new("app.ftl");
    assert!(
        project
            .keep_source_and_approve("en-US", rel, &EntryKey::message("hello"))
            .is_err()
    );
    assert!(
        project
            .keep_source_and_approve("fr", rel, &EntryKey::message("nope"))
            .is_err()
    );
    assert!(
        project
            .keep_source_and_approve("xx", rel, &EntryKey::message("hello"))
            .is_err()
    );
}

#[test]
fn bom_catalog_can_be_edited_and_saved() {
    let tmp = TempDir::new("bom-save");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\n");
    tmp.write("locales/fr/app.ftl", "\u{feff}hello = Bonjour\n");
    let mut project = Project::open(&tmp.0).unwrap();
    let rel = PathBuf::from("app.ftl");
    project
        .apply_edit(
            "fr",
            &rel,
            &EntryKey::message("hello"),
            &value_part("Salut"),
        )
        .unwrap();
    // Used to always fail here with a false external-change conflict.
    project.save_file("fr", &rel).unwrap();
    let written = tmp.read("locales/fr/app.ftl");
    assert!(written.starts_with('\u{feff}'), "{written:?}");
    assert!(written.contains("hello = Salut"), "{written:?}");
}

#[test]
fn save_refuses_to_clobber_externally_created_target_file() {
    let tmp = TempDir::new("external-create");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\n");
    tmp.write("locales/fr/browser/menu.ftl", "file = Fichier\n");
    let mut project = Project::open(&tmp.0).unwrap();
    let rel = PathBuf::from("app.ftl");
    // Scaffold the fr target in memory, then someone else creates it.
    project
        .apply_edit(
            "fr",
            &rel,
            &EntryKey::message("hello"),
            &value_part("Salut"),
        )
        .unwrap();
    tmp.write("locales/fr/app.ftl", "hello = External\n");
    let err = project.save_file("fr", &rel).unwrap_err();
    assert!(err.to_string().contains("changed on disk"), "{err}");
    assert!(tmp.read("locales/fr/app.ftl").contains("External"));
}

#[test]
fn seed_stays_missing_after_source_text_moves() {
    let tmp = TempDir::new("seed-source-move");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\n");
    let mut project = Project::open(&tmp.0).unwrap();
    project.create_language("fr").unwrap();
    drop(project);
    // The source text changes after the seed was recorded; the seeded
    // copy is still an untranslated copy, not a translation.
    tmp.write("locales/en-US/app.ftl", "hello = Hello there\n");
    let project = Project::open(&tmp.0).unwrap();
    let progress = project.progress("fr", None);
    assert_eq!(progress.missing, 1, "{progress:?}");
    assert_eq!(progress.translated, 0, "{progress:?}");
}

#[cfg(unix)]
#[test]
fn symlinked_locale_directory_is_not_followed() {
    let tmp = TempDir::new("symlink-locale");
    tmp.write("locales/en-US/app.ftl", "hello = Hello\n");
    tmp.write("locales/fr/app.ftl", "hello = Bonjour\n");
    let outside = TempDir::new("symlink-outside");
    outside.write("app.ftl", "hello = Outside\n");
    std::os::unix::fs::symlink(outside.0.join("app.ftl"), tmp.0.join("locales/de-link.ftl"))
        .unwrap();
    std::os::unix::fs::symlink(outside.0.clone(), tmp.0.join("locales/de")).unwrap();
    let project = Project::open(&tmp.0).unwrap();
    assert_eq!(project.locale_codes(), vec!["en-US", "fr"]);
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
