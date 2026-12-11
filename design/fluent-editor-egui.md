# Fluent Editor — guide d'implémentation egui

Design de référence : https://claude.ai/artifact/NAHua7qFpeSaw4VWfpbS8A (4 écrans : Overview, Editor, Table).
Cible : `eframe` / `egui` 0.31+ et `egui_extras` (pour `TableBuilder`). Les noms d'API (`corner_radius`, `Margin::symmetric(i8, i8)`) sont ceux de 0.31 ; en 0.30 ou avant, ce sont `rounding` et des `f32`.

Principe : tout est **plat**. Pas d'ombres, pas de dégradés, un seul rayon (8), des bordures de 1 px. Ça se traduit directement en `Frame`.

---

## 1. Tokens

| Rôle | Hex | Usage |
|---|---|---|
| `BG` | `#F6F7F9` | fond de l'app, en-têtes de table, colonne source |
| `SURFACE` | `#FFFFFF` | cartes, sidebar, champs |
| `BORDER` | `#E4E7EC` | bordures 1 px, séparateurs, fond des barres |
| `INK` | `#1D2433` | texte principal |
| `MUTED` | `#5B6577` | texte secondaire, labels |
| `ACCENT` | `#3451D1` | action principale, onglet actif, barre **Translated** |
| `ACCENT_SOFT` | `#E8ECFB` | fond de l'onglet actif, ligne sélectionnée |
| `APPROVED` | `#137A4B` | barre et pastille **Approved** |
| `APPROVED_SOFT` | `#E6F5EC` | fond de pastille verte |
| `REVIEW` | `#B45309` | Needs review |
| `MISSING` | `#C0262D` | Missing (et Invalid) |

Tailles de texte : titre de page 32 gras · valeur de tuile 28 gras · corps 14 · labels 13 · légendes 11–12 · clés de message en monospace 13 semi-gras.
Espacements : marge de page 40 × 32 · gap entre blocs 16 · padding de carte 16–20 · hauteur de ligne de table 56 · en-tête de table 72.
Police : Inter (voir §2).

```rust
// theme.rs
use egui::{Color32, CornerRadius, Stroke};

pub const BG: Color32 = Color32::from_rgb(0xF6, 0xF7, 0xF9);
pub const SURFACE: Color32 = Color32::WHITE;
pub const BORDER: Color32 = Color32::from_rgb(0xE4, 0xE7, 0xEC);
pub const INK: Color32 = Color32::from_rgb(0x1D, 0x24, 0x33);
pub const MUTED: Color32 = Color32::from_rgb(0x5B, 0x65, 0x77);
pub const ACCENT: Color32 = Color32::from_rgb(0x34, 0x51, 0xD1);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(0xE8, 0xEC, 0xFB);
pub const APPROVED: Color32 = Color32::from_rgb(0x13, 0x7A, 0x4B);
pub const APPROVED_SOFT: Color32 = Color32::from_rgb(0xE6, 0xF5, 0xEC);
pub const REVIEW: Color32 = Color32::from_rgb(0xB4, 0x53, 0x09);
pub const MISSING: Color32 = Color32::from_rgb(0xC0, 0x26, 0x2D);

pub fn apply(ctx: &egui::Context) {
    let mut v = egui::Visuals::light();
    v.panel_fill = BG;
    v.window_fill = SURFACE;
    v.extreme_bg_color = SURFACE; // fond des TextEdit
    v.selection.bg_fill = ACCENT_SOFT;
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, INK);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
        w.corner_radius = CornerRadius::same(8);
    }
    v.widgets.inactive.bg_fill = SURFACE;
    v.widgets.inactive.weak_bg_fill = SURFACE;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    ctx.set_visuals(v);

    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(14.0, 8.0);
        s.spacing.interact_size.y = 36.0; // 44 dans la maquette (tactile) ; 32–36 suffit sur desktop
    });
}
```

## 2. Police (Inter)

```rust
fn load_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "inter".into(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../assets/Inter-Regular.ttf"))),
    );
    fonts.families.get_mut(&egui::FontFamily::Proportional).unwrap().insert(0, "inter".into());
    ctx.set_fonts(fonts);
}
```
Pour le gras, ajoutez `Inter-SemiBold.ttf` comme famille `FontFamily::Name("inter-bold".into())`, ou utilisez `.strong()` si vous restez sur la police par défaut.

## 3. Modèle de données

```rust
#[derive(Clone, Copy, PartialEq)]
pub enum View { Overview, Editor, Table }

#[derive(Clone, Copy, PartialEq)]
pub enum Status { Missing, Invalid, Translated, Approved, NeedsReview }

impl Status {
    pub fn color(self) -> egui::Color32 {
        use crate::theme::*;
        match self {
            Status::Translated => ACCENT,
            Status::Approved => APPROVED,
            Status::NeedsReview => REVIEW,
            Status::Missing | Status::Invalid => MISSING,
        }
    }
}

pub struct Lang {
    pub code: String,        // "fr"
    pub name: String,        // "French"
    pub visible: bool,       // colonne affichée dans Table
    pub total: usize,
    pub translated: usize,
    pub approved: usize,
}

pub struct Message {
    pub key: String,
    pub file: String,                 // "app.ftl"
    pub source: String,
    pub values: Vec<(String, Status)>, // un élément par langue, même ordre que `langs`
}

pub struct App {
    pub view: View,
    pub langs: Vec<Lang>,     // langues cibles ; la source (en) est à part
    pub messages: Vec<Message>,
    pub selected: usize,
    pub search: String,
    pub filter: Filter,       // All | Missing | Invalid | NeedsReview
}
```

## 4. Structure générale

```rust
impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        egui::SidePanel::left("sidebar")
            .exact_width(232.0)
            .resizable(false)
            .frame(egui::Frame::new().fill(SURFACE).inner_margin(egui::Margin::symmetric(12, 24)))
            .show(ctx, |ui| self.sidebar(ui));

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::symmetric(40, 32)))
            .show(ctx, |ui| match self.view {
                View::Overview => self.overview(ui),
                View::Editor => self.editor(ui),
                View::Table => self.table(ui),
            });
    }
}
```

### Helpers réutilisables

```rust
pub fn card() -> egui::Frame {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(8)
        .inner_margin(16)
}

pub fn nav_item(ui: &mut egui::Ui, label: &str, active: bool) -> egui::Response {
    let (fill, fg) = if active { (ACCENT_SOFT, ACCENT) } else { (Color32::TRANSPARENT, MUTED) };
    ui.add_sized(
        [ui.available_width(), 36.0],
        egui::Button::new(egui::RichText::new(label).strong().color(fg))
            .fill(fill)
            .stroke(Stroke::NONE)
            .corner_radius(8),
    )
}

/// Mini barre étiquetée : "Translated ▬▬▬ 100%"
pub fn mini_bar(ui: &mut egui::Ui, label: &str, pct: f32, color: Color32) {
    ui.horizontal(|ui| {
        ui.add_sized([62.0, 14.0], egui::Label::new(egui::RichText::new(label).size(11.0).color(MUTED)));
        ui.add(egui::ProgressBar::new(pct).desired_height(4.0).desired_width(ui.available_width() - 36.0)
            .fill(color).corner_radius(2));
        ui.label(egui::RichText::new(format!("{:.0}%", pct * 100.0)).size(11.0).color(MUTED));
    });
}

/// Pastille de statut (8 px)
pub fn dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
}

/// Pill "Translated" / "Not approved"
pub fn pill(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) {
    egui::Frame::new().fill(bg).corner_radius(12).inner_margin(egui::Margin::symmetric(10, 3))
        .show(ui, |ui| ui.label(egui::RichText::new(text).size(12.0).strong().color(fg)));
}

/// Chip de filtre (All / Missing / Invalid / Needs review)
pub fn chip(ui: &mut egui::Ui, text: &str, active: bool) -> egui::Response {
    let (fill, fg) = if active { (ACCENT, Color32::WHITE) } else { (SURFACE, MUTED) };
    ui.add(egui::Button::new(egui::RichText::new(text).size(13.0).strong().color(fg))
        .fill(fill).stroke(Stroke::new(1.0, if active { ACCENT } else { BORDER })).corner_radius(22))
}
```

## 5. Sidebar (commune aux 3 écrans)

Ordre de haut en bas : titre de l'app → 3 `nav_item` (Overview, Editor, Table) → section **LANGUAGES** → section **FILES**.

```rust
fn sidebar(&mut self, ui: &mut egui::Ui) {
    ui.label(egui::RichText::new("Fluent Editor").size(17.0).strong());
    ui.add_space(12.0);
    for (v, name) in [(View::Overview, "Overview"), (View::Editor, "Editor"), (View::Table, "Table")] {
        if nav_item(ui, name, self.view == v).clicked() { self.view = v; }
    }
    ui.add_space(20.0);

    section_title(ui, "LANGUAGES");
    for l in &self.langs {
        ui.label(egui::RichText::new(&l.code).strong());
        mini_bar(ui, "Translated", l.translated as f32 / l.total as f32, ACCENT);
        mini_bar(ui, "Approved",   l.approved   as f32 / l.total as f32, APPROVED);
    }
    ui.label(egui::RichText::new("Source: en").size(12.0).color(MUTED));
    ui.add_space(20.0);

    section_title(ui, "FILES");
    egui::ScrollArea::vertical().show(ui, |ui| {
        for f in &self.files {
            ui.horizontal(|ui| {
                ui.label(format!("{}.ftl", f.name));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new(f.count.to_string()).color(MUTED));
                });
            });
        }
    });
}

fn section_title(ui: &mut egui::Ui, t: &str) {
    ui.label(egui::RichText::new(t).size(11.0).strong().color(MUTED));
}
```

## 6. Overview

1. Titre `h1` 32 gras : « Everything is translated » (adapter si ce n'est pas 100 %), puis une ligne `MUTED` : « 745 of 745 messages are done in French. Nothing missing or invalid. »
2. **4 tuiles** : `ui.columns(4, |cols| …)`, chacune dans `card()` avec label 13 `MUTED`, valeur 28 gras, légende 12 `MUTED`. Contenu : Languages, Catalog files, Approved, Needs review.
3. **Carte Files** : un `egui::Grid` à 3 colonnes (nom 160 px · barre Translated · barre Approved), en-tête `TRANSLATED` / `APPROVED` en 12 gras `MUTED`. Chaque barre : `ProgressBar` hauteur 8 + compteur `17/17` aligné à droite.

```rust
egui::Grid::new("files").num_columns(3).spacing([24.0, 0.0]).show(ui, |ui| {
    for f in &self.files {
        ui.add_sized([160.0, 32.0], egui::Label::new(egui::RichText::new(format!("{}.ftl", f.name)).strong()));
        ui.add(egui::ProgressBar::new(f.translated_pct()).desired_height(8.0).fill(ACCENT).text(format!("{}/{}", f.translated, f.total)));
        ui.add(egui::ProgressBar::new(f.approved_pct()).desired_height(8.0).fill(APPROVED).text(format!("{}/{}", f.approved, f.total)));
        ui.end_row();
    }
});
```

## 7. Editor

Deux colonnes sous une barre d'outils (champ de recherche + 4 chips). Utilisez `egui_extras::StripBuilder` :

```rust
StripBuilder::new(ui)
    .size(Size::exact(340.0)) // liste des messages
    .size(Size::remainder())  // détail
    .horizontal(|mut strip| {
        strip.cell(|ui| self.message_list(ui));
        strip.cell(|ui| self.message_detail(ui));
    });
```

**Liste (340 px)** : dans `card()`, `ScrollArea::vertical().show_rows(ui, 52.0, n, …)`. Chaque ligne : clé en monospace 13 semi-gras, dessous le texte source en 13 `MUTED`. La ligne sélectionnée a le fond `ACCENT_SOFT` (`ui.painter().rect_filled(rect, 0, ACCENT_SOFT)` puis `ui.interact(rect, id, Sense::click())`).

**Détail** : dans `card()` avec marge 28.
- Ligne du haut : clé en monospace 20 gras ; à droite deux `pill` : « Translated » (`ACCENT` sur `ACCENT_SOFT`) et « Not approved » (`MUTED` sur `BG` avec bordure) ou « Approved » (`APPROVED` sur `APPROVED_SOFT`).
- Commentaire du traducteur en 13 `MUTED`.
- `ENGLISH (SOURCE)` : label 12 gras `MUTED`, puis un `Frame` fond `BG`, rayon 8, padding 12, avec le texte source en 15.
- `FRENCH` : label 12 gras, puis `TextEdit::multiline` (`desired_width(f32::INFINITY)`), bordure `ACCENT` quand il a le focus.
- Boutons : **Approve** (fond `ACCENT`, texte blanc) et **Next message** (bouton neutre).

## 8. Table (vue globale multi-langues)

Barre d'outils : recherche (`TextEdit::singleline().hint_text("Search keys and text in every language")`), `ComboBox` « All files », menu **Languages**, 4 chips. Puis une ligne de résumé (`745 messages · 18 files · 2 languages`) à gauche et la légende à droite (Translated bleu, Approved vert, Needs review ambre, Missing rouge).

### Menu Languages (masquer des colonnes)

```rust
let shown = self.langs.iter().filter(|l| l.visible).count() + 1; // +1 pour la source
ui.menu_button(format!("Languages · {}/{}", shown, self.langs.len() + 1), |ui| {
    ui.label(egui::RichText::new("SHOW COLUMNS").size(11.0).strong().color(MUTED));
    let mut always = true;
    ui.add_enabled(false, egui::Checkbox::new(&mut always, "English · source")); // la source reste visible
    for l in &mut self.langs {
        ui.checkbox(&mut l.visible, &l.name);
    }
    ui.separator();
    if ui.button("Show all languages").clicked() {
        for l in &mut self.langs { l.visible = true; }
    }
});
```
Pour que le menu reste ouvert quand on coche une case, utilisez `egui::containers::menu::MenuButton` avec `MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside)` (0.31+). Sinon le menu se ferme à chaque clic.

### Tableau

```rust
let vis: Vec<usize> = self.langs.iter().enumerate().filter(|(_, l)| l.visible).map(|(i, _)| i).collect();

egui::Frame::new().fill(SURFACE).stroke(Stroke::new(1.0, BORDER)).corner_radius(8).show(ui, |ui| {
    egui::ScrollArea::horizontal().show(ui, |ui| {
        TableBuilder::new(ui)
            .vscroll(true)
            .column(Column::exact(300.0))                  // clé + fichier
            .column(Column::exact(220.0))                  // English (source)
            .columns(Column::exact(220.0), vis.len())      // une colonne par langue visible
            .column(Column::exact(160.0))                  // bouton "+ Language"
            .header(72.0, |mut h| {
                h.col(|ui| { ui.label(egui::RichText::new("KEY").size(12.0).strong().color(MUTED)); });
                h.col(|ui| { ui.label(egui::RichText::new("English").strong()); ui.label(egui::RichText::new("Source").size(11.0).color(MUTED)); });
                for &i in &vis {
                    let l = &self.langs[i];
                    h.col(|ui| {
                        ui.label(egui::RichText::new(&l.name).strong());
                        mini_bar(ui, "Translated", l.translated as f32 / l.total as f32, ACCENT);
                        mini_bar(ui, "Approved",   l.approved   as f32 / l.total as f32, APPROVED);
                    });
                }
                h.col(|ui| { if ui.button("+ Language").clicked() { /* ouvre le dialogue */ } });
            })
            .body(|body| {
                body.rows(56.0, self.filtered.len(), |mut row| {
                    let m = &mut self.messages[self.filtered[row.index()]];
                    row.col(|ui| {
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new(&m.key).monospace().size(13.0).strong());
                            ui.label(egui::RichText::new(&m.file).size(11.0).color(MUTED));
                        });
                    });
                    row.col(|ui| { ui.label(&m.source); });
                    for &i in &vis {
                        row.col(|ui| {
                            ui.horizontal(|ui| {
                                dot(ui, m.values[i].1.color());
                                // cellule éditable directement, pas de bouton Edit
                                ui.add(egui::TextEdit::singleline(&mut m.values[i].0)
                                    .frame(false).desired_width(f32::INFINITY));
                            });
                        });
                    }
                    row.col(|_| {});
                });
            });
    });
});
```

Notes :
- La **colonne Key épinglée** de la maquette n'existe pas dans `egui_extras`. Deux options : l'accepter (la clé défile avec le reste), ou dessiner deux `TableBuilder` côte à côte (clé à gauche, langues à droite dans un `ScrollArea::horizontal`) en synchronisant le scroll vertical via `scroll_to_row` / `vertical_scroll_offset`. Je commencerais par la première.
- `body.rows` ne rend que les lignes visibles : OK pour 745 messages et au-delà.
- Les lignes de séparation (1 px `BORDER`) : `.striped(false)` et un `ui.painter().hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, BORDER))` en bas de chaque cellule, ou activez simplement `striped(true)` si vous préférez.
- Pas de bouton Approve par ligne : l'approbation se fait dans l'écran Editor.

## 9. Ordre d'implémentation conseillé

1. `theme.rs` + police → l'app doit déjà « ressembler » au design avec un panneau vide.
2. Sidebar + navigation entre les 3 vues.
3. Overview (tuiles + liste des fichiers) : le plus simple, valide les `Frame` et `ProgressBar`.
4. Table (`TableBuilder`, puis menu Languages).
5. Editor (`StripBuilder`, liste + détail).
6. Filtres et recherche : un `Vec<usize>` d'indices filtrés (`self.filtered`) recalculé quand le texte, la puce ou le fichier change.

## 10. Écarts assumés avec la maquette

- Hauteur des contrôles : 36 px au lieu de 44 px (la maquette vise aussi le tactile).
- Colonne Key non épinglée (voir §8).
- « Invalid » réutilise la couleur `MISSING` : la maquette ne lui donne pas de teinte propre.
- Les données de la maquette sont partielles (8 fichiers sur 18, une seule langue cible) ; le code ci-dessus ne dépend pas de ces nombres.
