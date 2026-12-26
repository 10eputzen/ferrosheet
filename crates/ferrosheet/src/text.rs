//! All user-facing strings in one place, in German and English. The language follows
//! the system (German on a German system, English everywhere else); the environment
//! variable `FERROSHEET_LANG=de|en` overrides it.

use std::sync::OnceLock;

use ferrosheet_core::{LoadError, Locale, Loss, NumberFormat};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    De,
    En,
}

pub fn lang() -> Lang {
    static LANG: OnceLock<Lang> = OnceLock::new();
    *LANG.get_or_init(|| {
        // Tests always run in English, whatever the machine's language.
        if cfg!(test) {
            return Lang::En;
        }
        let tag = std::env::var("FERROSHEET_LANG")
            .ok()
            .or_else(sys_locale::get_locale)
            .unwrap_or_default();
        if tag.to_ascii_lowercase().starts_with("de") {
            Lang::De
        } else {
            Lang::En
        }
    })
}

/// How cell values are shown: German style on German systems, neutral otherwise.
pub fn locale() -> Locale {
    match lang() {
        Lang::De => Locale::German,
        Lang::En => Locale::Invariant,
    }
}

fn pick(de: &'static str, en: &'static str) -> &'static str {
    match lang() {
        Lang::De => de,
        Lang::En => en,
    }
}

macro_rules! texts {
    ($($(#[$attr:meta])* $name:ident: $de:expr, $en:expr;)*) => {
        $($(#[$attr])* pub fn $name() -> &'static str { pick($de, $en) })*
    };
}

pub const APP: &str = "ferrosheet";
pub const HOMEPAGE: &str = "https://github.com/10eputzen/ferrosheet";

pub fn filter_shown(shown: usize, total: usize) -> String {
    match lang() {
        Lang::De => format!("{shown} von {total} Zeilen angezeigt"),
        Lang::En => format!("{shown} of {total} rows shown"),
    }
}

pub fn version(v: &str) -> String {
    match lang() {
        Lang::De => format!("Version {v}"),
        Lang::En => format!("Version {v}"),
    }
}

texts! {
    new_file: "Neu", "New";
    new_button: "Neue Tabelle", "New spreadsheet";
    untitled: "Unbenannt", "Untitled";
    default_sheet: "Tabelle1", "Sheet1";
    open: "Öffnen …", "Open …";
    open_hint: "Excel-Datei hierher ziehen, mit Strg+O öffnen oder Strg+N für eine neue Tabelle",
        "Drop a spreadsheet here, press Ctrl+O to open or Ctrl+N for a new one";
    file_filter: "Tabellen", "Spreadsheets";
    loading: "Lade …", "Loading …";
    load_failed: "Datei konnte nicht geöffnet werden", "Could not open the file";
    ok: "OK", "OK";
    // empty_sheet removed: empty sheets now show the interactive virtual grid.
    search: "Suchen", "Search";
    all_sheets: "Alle Blätter", "All sheets";
    regex: "Regex", "Regex";
    regex_hint: "Suchtext als regulären Ausdruck lesen, z. B. ^M(ü|ei)er$",
        "Treat the search as a regular expression, e.g. ^M(ue|ei)er$";
    invalid_regex: "Ungültiger Ausdruck", "Invalid expression";
    no_hits: "Keine Treffer", "No matches";
    search_enter: "Enter drücken zum Suchen", "Press Enter to search";
    prev_hit: "Vorheriger Treffer (Umschalt+F3)", "Previous match (Shift+F3)";
    next_hit: "Nächster Treffer (F3)", "Next match (F3)";
    close_search: "Suche schließen (Esc)", "Close search (Esc)";
    update_failed: "Aktualisierung fehlgeschlagen", "Update failed";
    save: "Speichern", "Save";
    save_hint: "Speichern (Strg+S), Speichern unter (Strg+Umschalt+S)",
        "Save (Ctrl+S), Save as (Ctrl+Shift+S)";
    saved: "Gespeichert", "Saved";
    save_failed: "Speichern fehlgeschlagen", "Saving failed";
    xlsx_filter: "Excel-Arbeitsmappe", "Excel workbook";
    preparing_edit: "Bearbeiten wird vorbereitet …", "Preparing to edit …";
    formula_bar_hint: "Klicken zum Bearbeiten. Oder in der Zelle einfach lostippen, F2 oder Doppelklick.",
        "Click to edit. Or just start typing on a cell, press F2 or double-click it.";
    editing_hint: "Bearbeiten – Enter übernimmt, Tab geht nach rechts, Esc bricht ab",
        "Editing – Enter saves, Tab moves right, Esc cancels";
    edit_failed: "Bearbeiten nicht möglich", "Editing not possible";
    unsaved_title: "Ungespeicherte Änderungen", "Unsaved changes";
    discard: "Verwerfen", "Discard";
    cancel: "Abbrechen", "Cancel";
    bold: "F", "B";
    bold_hint: "Fett (Strg+B)", "Bold (Ctrl+B)";
    italic: "K", "I";
    italic_hint: "Kursiv (Strg+I)", "Italic (Ctrl+I)";
    font_size: "Schriftgröße", "Font size";
    font_size_inc: "Schriftgrad vergrößern", "Increase font size";
    font_size_dec: "Schriftgrad verkleinern", "Decrease font size";
    align: "Ausrichtung", "Alignment";
    align_left: "Linksbündig", "Align left";
    align_center: "Zentriert", "Align center";
    align_right: "Rechtsbündig", "Align right";
    align_auto: "Automatisch", "Automatic";
    text_color: "Schriftfarbe", "Text colour";
    fill_color: "Füllfarbe", "Fill colour";
    no_color: "Keine", "None";
    number_format: "Zahlenformat", "Number format";
    menu_file: "Datei", "File";
    menu_edit: "Bearbeiten", "Edit";
    menu_view: "Ansicht", "View";
    menu_help: "Hilfe", "Help";
    about: "Über ferrosheet …", "About ferrosheet …";
    licence: "Freie Software, MIT- oder Apache-2.0-Lizenz", "Free software, MIT or Apache 2.0 licence";
    check_updates: "Nach Updates suchen", "Check for updates";
    checking: "Suche nach Updates …", "Checking for updates …";
    up_to_date: "Das ist die neueste Version.", "This is the latest version.";
    check_failed: "Suche fehlgeschlagen", "Check failed";
    update_off: "Die Update-Suche ist in dieser Version ausgeschaltet.", "Updates are turned off in this build.";
    settings: "Einstellungen …", "Settings …";
    settings_title: "Einstellungen", "Settings";
    updates: "Updates", "Updates";
    auto_update: "Automatisch nach Updates suchen (einmal am Tag)",
        "Check for updates automatically (once a day)";
    auto_update_hint: "Fragt beim Start GitHub nach der neuesten Version, sonst wird nichts gesendet. Neue Versionen werden im Hintergrund geladen und beim nächsten Start installiert.",
        "Asks GitHub for the latest version at start; nothing else is sent. New versions download in the background and install at the next start.";
    beta_channel: "Beta-Versionen erhalten", "Get beta versions";
    beta_hint: "Vorabversionen mit neuen Funktionen, die noch nicht fertig getestet sind.",
        "Pre-releases with new features that are not fully tested yet.";
    menu_format: "Format", "Format";
    menu_data: "Daten", "Data";
    sort_ascending: "Aufsteigend sortieren (A–Z)", "Sort ascending (A–Z)";
    sort_descending: "Absteigend sortieren (Z–A)", "Sort descending (Z–A)";
    sort_dialog: "Sortieren …", "Sort …";
    sort_title: "Sortieren", "Sort";
    sort_has_header: "Daten haben eine Überschriftenzeile", "My data has a header row";
    sort_case_sensitive: "Groß-/Kleinschreibung beachten", "Case sensitive";
    sort_by: "Sortieren nach", "Sort by";
    sort_then_by: "Dann nach", "Then by";
    sort_add_level: "+ Ebene hinzufügen", "+ Add level";
    sort_asc_short: "A–Z", "A–Z";
    sort_desc_short: "Z–A", "Z–A";
    sort_apply: "Sortieren", "Sort";
    column_label: "Spalte", "Column";
    filter: "Filter", "Filter";
    filter_select_all: "(Alle auswählen)", "(Select all)";
    filter_empty: "(Leer)", "(Empty)";
    filter_clear: "Filter löschen", "Clear filter";
    filter_apply: "Anwenden", "Apply";
    freeze: "Fixieren", "Freeze panes";
    freeze_top_row: "Oberste Zeile fixieren", "Freeze top row";
    freeze_first_col: "Erste Spalte fixieren", "Freeze first column";
    freeze_at_cursor: "Bis zur aktuellen Zelle fixieren", "Freeze above and left of the cursor";
    unfreeze: "Fixierung aufheben", "Unfreeze";
    recent: "Zuletzt geöffnet", "Recent files";
    no_recent: "Noch keine Dateien", "No files yet";
    open_button: "Datei öffnen …", "Open file …";
    save_as: "Speichern unter …", "Save as …";
    export_pdf: "Als PDF exportieren …", "Export as PDF …";
    print: "Drucken …", "Print …";
    pdf_filter: "PDF-Dokument", "PDF document";
    pdf_working: "PDF wird erstellt …", "Creating PDF …";
    pdf_failed: "PDF-Export fehlgeschlagen", "PDF export failed";
    pdf_opened: "PDF zum Drucken geöffnet", "PDF opened for printing";
    nothing_to_print: "Nichts zu drucken: das Blatt ist leer", "Nothing to print: the sheet is empty";
    exit: "Beenden", "Exit";
    undo: "Rückgängig", "Undo";
    redo: "Wiederholen", "Redo";
    cut: "Ausschneiden", "Cut";
    copy: "Kopieren", "Copy";
    copy_raw: "Rohwerte kopieren", "Copy raw values";
    clear_contents: "Inhalte löschen", "Clear contents";
    paste: "Einfügen", "Paste";
    copy_markdown: "Als Markdown-Tabelle kopieren", "Copy as Markdown table";
    fill_down: "Nach unten ausfüllen", "Fill down";
    fill_right: "Nach rechts ausfüllen", "Fill right";
    insert_rows_above: "Zeilen oberhalb einfügen", "Insert rows above";
    insert_rows_below: "Zeilen unterhalb einfügen", "Insert rows below";
    insert_cols_left: "Spalten links einfügen", "Insert columns left";
    insert_cols_right: "Spalten rechts einfügen", "Insert columns right";
    delete_rows: "Zeilen löschen", "Delete rows";
    delete_cols: "Spalten löschen", "Delete columns";
    lossy_title: "Nicht alles bleibt erhalten", "Not everything will be kept";
    save_copy: "Als Kopie speichern …", "Save as copy …";
    save_anyway: "Trotzdem speichern", "Save anyway";
    find: "Suchen …", "Find …";
    replace_menu: "Ersetzen …", "Replace …";
    go_to: "Gehe zu …", "Go to …";
    match_case: "Groß/klein beachten", "Match case";
    replace_with: "Ersetzen durch", "Replace with";
    replace: "Ersetzen", "Replace";
    replace_all: "Alle ersetzen", "Replace all";
    replace_hint: "Ersetzt im Zellinhalt, auch in Formeln. Strg+Z macht es rückgängig.",
        "Replaces in the cell contents, formulas included. Ctrl+Z undoes it.";
    name_box: "Namenfeld", "Name box";
    name_box_hint: "Zelle, Bereich oder Name eingeben und Enter drücken, z. B. B200, Tabelle2!A1 oder A1:C10 (Strg+G). Ein neuer Name benennt die Auswahl.",
        "Type a cell, range or name and press Enter, e.g. B200, Sheet2!A1 or A1:C10 (Ctrl+G). A new name names the selection.";
    invalid_reference: "Kein gültiger Bezug oder Name – z. B. B200, Tabelle2!A1, A1:C10 oder Preise",
        "Not a cell, range or name – try B200, Sheet2!A1, A1:C10 or Prices";
    names_menu: "Namen", "Names";
    names_menu_hint: "Benannte Bereiche der Datei", "Named ranges in this file";
    autosum: "Σ", "Σ";
    autosum_hint: "AutoSumme (Alt+=): summiert die Zahlen darüber oder links davon",
        "AutoSum (Alt+=): adds up the numbers above or to the left";
    bold_name: "Fett", "Bold";
    italic_name: "Kursiv", "Italic";
    zoom_in: "Vergrößern", "Zoom in";
    zoom_out: "Verkleinern", "Zoom out";
    zoom_reset: "Originalgröße (100 %)", "Actual size (100 %)";
    zoom_hint: "Zoom – eintippen oder ziehen", "Zoom – type or drag";
    select_column: "Spalte auswählen", "Select column";
    select_row: "Zeile auswählen", "Select row";
    fit_width: "Optimale Spaltenbreite", "Autofit column width";
    fit_height: "Optimale Zeilenhöhe", "Autofit row height";
    new_sheet: "Neues Blatt", "New sheet";
    sheet: "Blatt", "Sheet";
    command_palette: "Alle Befehle …", "All commands …";
    palette_hint: "Befehl, Blatt oder Datei suchen", "Search commands, sheets and files";
    no_commands: "Nichts gefunden", "Nothing found";
    rename_sheet: "Umbenennen", "Rename";
    delete_sheet: "Blatt löschen", "Delete sheet";
    delete_sheet_title: "Blatt löschen?", "Delete sheet?";
    delete: "Löschen", "Delete";
    sheet_rename_hint: "Doppelklick zum Umbenennen, Rechtsklick für mehr",
        "Double-click to rename, right-click for more";
    formulas_loading: "Formeln werden noch geladen …", "Formulas are still loading …";
    formula_label: "fx", "fx";
    #[cfg(windows)]
    file_type: "Tabelle", "Spreadsheet";
    #[cfg(windows)]
    app_description: "Schneller Betrachter für Excel- und ODS-Tabellen",
        "Fast viewer for Excel and ODS spreadsheets";
    #[cfg(windows)]
    registered: "ferrosheet ist jetzt unter „Öffnen mit“ eingetragen. In den Einstellungen, die sich gerade öffnen, kannst du es als Standard-App festlegen.",
        "ferrosheet is now listed under \"Open with\". In the settings page that just opened you can make it the default app.";
    #[cfg(target_os = "linux")]
    registered: "ferrosheet öffnet jetzt Tabellen per Doppelklick und steht im Anwendungsmenü.",
        "ferrosheet now opens spreadsheets on double-click and is listed in the application menu.";
    #[cfg(any(windows, target_os = "linux"))]
    unregistered: "ferrosheet ist nicht mehr mit Tabellen verknüpft.",
        "ferrosheet is no longer associated with spreadsheets.";
    #[cfg(any(windows, target_os = "linux"))]
    set_default: "Als Standard-App festlegen …", "Set as default app …";
    #[cfg(any(windows, target_os = "linux"))]
    register_failed: "Verknüpfung fehlgeschlagen", "Association failed";
}

/// Shortcut shown next to a menu entry, e.g. "Strg+S".
pub fn shortcut(keys: &str) -> String {
    match lang() {
        Lang::De => keys
            .replace("Ctrl", "Strg")
            .replace("Shift", "Umschalt")
            .replace("Del", "Entf"),
        Lang::En => keys.to_owned(),
    }
}

pub fn delete_sheet_question(name: &str) -> String {
    match lang() {
        Lang::De => {
            format!("Blatt „{name}“ mit allen Inhalten löschen? Rückgängig geht mit Strg+Z.")
        }
        Lang::En => {
            format!("Delete sheet \"{name}\" with everything on it? Ctrl+Z brings it back.")
        }
    }
}

pub fn cannot_edit(reason: &str) -> String {
    let reason = if reason.is_empty() { "?" } else { reason };
    match lang() {
        Lang::De => {
            format!("ferrosheet kann diese Datei nicht bearbeiten, nur anzeigen. Grund: {reason}")
        }
        Lang::En => format!("ferrosheet can show this file but not edit it. Reason: {reason}"),
    }
}

pub fn save_question(file: &str) -> String {
    match lang() {
        Lang::De => format!("Änderungen an „{file}“ speichern?"),
        Lang::En => format!("Save changes to \"{file}\"?"),
    }
}

pub fn number_format_name(f: NumberFormat) -> &'static str {
    match f {
        NumberFormat::General => pick("Standard", "General"),
        NumberFormat::Decimal2 => pick("Zahl (0,00)", "Number (0.00)"),
        NumberFormat::Currency => pick("Währung (€)", "Currency (€)"),
        NumberFormat::Percent => pick("Prozent", "Percent"),
        NumberFormat::Date => pick("Datum", "Date"),
    }
}

pub fn hit_counter(current: usize, total: usize) -> String {
    match lang() {
        Lang::De => format!("{current} von {total}"),
        Lang::En => format!("{current} of {total}"),
    }
}

pub fn restarting() -> &'static str {
    match lang() {
        Lang::De => "Starte neu …",
        Lang::En => "Restarting …",
    }
}

pub fn update_ready(version: &str) -> String {
    match lang() {
        Lang::De => format!("Version {version} bereit – neu starten"),
        Lang::En => format!("Version {version} ready – restart"),
    }
}

/// Warning before overwriting an `.xlsx` that holds parts saving drops.
pub fn lossy_question(file: &str, losses: &[Loss]) -> String {
    let names: Vec<_> = losses.iter().map(|&l| loss_name(l)).collect();
    let list = names.join(", ");
    match lang() {
        Lang::De => format!(
            "„{file}“ enthält {list}. ferrosheet kann das noch nicht speichern – beim Überschreiben geht es verloren. Werte, Formeln, Formatierung, verbundene Zellen, Spaltenbreiten und fixierte Bereiche bleiben erhalten."
        ),
        Lang::En => format!(
            "\"{file}\" contains {list}. ferrosheet cannot save these yet – overwriting the file drops them. Values, formulas, formatting, merged cells, column widths and frozen panes are kept."
        ),
    }
}

fn loss_name(l: Loss) -> &'static str {
    match l {
        Loss::Comments => pick("Kommentare", "comments"),
        Loss::Validation => pick(
            "Dropdown-Listen bzw. Eingaberegeln",
            "drop-down lists or input rules",
        ),
        Loss::Filter => pick("Filter", "filters"),
        Loss::Tables => pick("formatierte Tabellen", "Excel tables"),
        Loss::Drawings => pick(
            "Diagramme, Bilder oder Formen",
            "charts, pictures or shapes",
        ),
        Loss::PivotTables => pick("Pivot-Tabellen", "pivot tables"),
        Loss::Protection => pick("Blattschutz", "sheet protection"),
    }
}

pub fn pdf_saved(name: &str) -> String {
    match lang() {
        Lang::De => format!("PDF gespeichert: {name}"),
        Lang::En => format!("PDF saved: {name}"),
    }
}

pub fn too_many_pages(pages: usize, max: usize) -> String {
    match lang() {
        Lang::De => format!(
            "Das wären {pages} Seiten, höchstens {max} gehen. Bitte einen kleineren Bereich markieren."
        ),
        Lang::En => {
            format!(
                "That would be {pages} pages, at most {max} are possible. Select a smaller range."
            )
        }
    }
}

pub fn copied(cells: u64) -> String {
    match (lang(), cells) {
        (Lang::De, 1) => "1 Zelle kopiert".into(),
        (Lang::De, n) => format!("{n} Zellen kopiert"),
        (Lang::En, 1) => "1 cell copied".into(),
        (Lang::En, n) => format!("{n} cells copied"),
    }
}

/// Status after a sort: how many rows, by which column, and whether a header stayed.
pub fn sorted(rows: u32, column: &str, header: bool) -> String {
    match (lang(), header) {
        (Lang::De, false) => format!("{rows} Zeilen nach Spalte {column} sortiert"),
        (Lang::De, true) => {
            format!("{rows} Zeilen nach Spalte {column} sortiert, Kopfzeile bleibt oben")
        }
        (Lang::En, false) => format!("{rows} rows sorted by column {column}"),
        (Lang::En, true) => format!("{rows} rows sorted by column {column}, header row kept"),
    }
}

pub fn replaced(cells: usize) -> String {
    match (lang(), cells) {
        (Lang::De, 1) => "1 Zelle ersetzt".into(),
        (Lang::De, n) => format!("{n} Zellen ersetzt"),
        (Lang::En, 1) => "1 cell replaced".into(),
        (Lang::En, n) => format!("{n} cells replaced"),
    }
}

pub fn name_defined(name: &str) -> String {
    match lang() {
        Lang::De => format!("Name „{name}“ festgelegt"),
        Lang::En => format!("Name \"{name}\" defined"),
    }
}

pub fn unknown_sheet(name: &str) -> String {
    match lang() {
        Lang::De => format!("Kein Blatt „{name}“"),
        Lang::En => format!("No sheet \"{name}\""),
    }
}

/// Status bar for a selection: average, count and sum like Excel; only the count
/// when there are no numbers (`numbers` = average and sum, already formatted).
pub fn summary(count: u64, numbers: Option<(&str, &str)>) -> String {
    match (lang(), numbers) {
        (Lang::De, Some((avg, sum))) => {
            format!("Mittelwert: {avg}    Anzahl: {count}    Summe: {sum}")
        }
        (Lang::De, None) => format!("Anzahl: {count}"),
        (Lang::En, Some((avg, sum))) => format!("Average: {avg}    Count: {count}    Sum: {sum}"),
        (Lang::En, None) => format!("Count: {count}"),
    }
}

pub fn selected(cells: u64) -> String {
    match lang() {
        Lang::De => format!("{cells} Zellen markiert"),
        Lang::En => format!("{cells} cells selected"),
    }
}

pub fn load_error(e: &LoadError) -> String {
    match (lang(), e) {
        (Lang::De, LoadError::Io(e)) => format!("Datei konnte nicht gelesen werden: {e}"),
        (Lang::De, LoadError::Format(e)) => format!("Datei ist keine lesbare Tabelle: {e}"),
        (Lang::De, LoadError::TooLarge(e)) => format!("Datei ist zu groß zum Öffnen: {e}"),
        (Lang::De, LoadError::Damaged) => "Die Datei ist beschädigt.".into(),
        (Lang::En, e) => {
            let s = e.to_string();
            let mut c = s.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tests_run_in_english_with_neutral_values() {
        assert_eq!(lang(), Lang::En);
        assert_eq!(locale(), Locale::Invariant);
        assert_eq!(copied(1), "1 cell copied");
        assert_eq!(load_error(&LoadError::Damaged), "The file is damaged");
    }
}
