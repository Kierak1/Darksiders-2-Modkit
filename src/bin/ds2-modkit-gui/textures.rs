use eframe::egui;
use std::path::PathBuf;
use std::sync::Arc;

use ds2_modkit::pack::dds;
use ds2_modkit::pack::texture_edit::{self, TextureApplyReport, TextureSlot};

use crate::app::{human, App, Tab};
use crate::job::Msg;

pub(crate) struct TextureUi {
    asset: Option<String>,
    slots: Vec<TextureSlot>,
    payload: Option<Arc<Vec<u8>>>,
    selected_slot: Option<usize>,
    preview: Option<dds::PreviewImage>,
    preview_handle: Option<egui::TextureHandle>,
    view_error: Option<String>,
    preview_error: Option<String>,
    view_mode: dds::PreviewMode,
    detail: usize,
    status: String,
    loading: bool,
}

impl Default for TextureUi {
    fn default() -> Self {
        Self {
            asset: None,
            slots: Vec::new(),
            payload: None,
            selected_slot: None,
            preview: None,
            preview_handle: None,
            view_error: None,
            preview_error: None,
            view_mode: dds::PreviewMode::Color,
            detail: dds::PREVIEW_MAX_SIDE,
            status: "Pick an asset, then Scan textures.".into(),
            loading: false,
        }
    }
}

#[allow(clippy::large_enum_variant)]
pub(crate) enum TextureEvent {
    Scanned {
        asset: String,
        payload: Arc<Vec<u8>>,
        slots: Vec<TextureSlot>,
    },
    Preview {
        slot: usize,
        image: dds::PreviewImage,
    },
    Exported {
        slot: usize,
        path: String,
        bytes: usize,
    },
    Applied {
        slot: usize,
        report: TextureApplyReport,
        payload: Arc<Vec<u8>>,
        slots: Vec<TextureSlot>,
        preview: Option<dds::PreviewImage>,
        preview_error: Option<String>,
    },
    Failed {
        action: String,
        error: String,
    },
}

fn trimmed_join(parts: &[String]) -> String {
    parts.join(" ").trim().trim_matches('"').trim().to_string()
}

fn path_arg(parts: &[String]) -> Option<PathBuf> {
    let path = trimmed_join(parts);
    (!path.is_empty()).then(|| PathBuf::from(path))
}

impl App {
    fn texture_resolve_asset(&self, query: &str) -> Result<String, String> {
        let query = query.trim().trim_matches('"');
        if query.is_empty() {
            if let Some(asset) = &self.textures.asset {
                return Ok(asset.clone());
            }
            return self
                .selected_asset
                .and_then(|i| self.assets.get(i))
                .map(|a| a.path.clone())
                .ok_or_else(|| "select or name an asset (texscan <asset filter/exact>)".into());
        }
        let needle = query.replace('\\', "/").to_lowercase();
        if let Some(row) = self.assets.iter().find(|a| a.path.to_lowercase() == needle) {
            return Ok(row.path.clone());
        }
        let matches: Vec<&str> = self
            .assets
            .iter()
            .filter(|a| a.path.to_lowercase().contains(&needle))
            .map(|a| a.path.as_str())
            .collect();
        match matches.as_slice() {
            [] => Err(format!("no manifest asset matches {query:?}")),
            [one] => Ok((*one).to_string()),
            many => Err(format!(
                "{} assets match {query:?} ({}); name one exactly",
                many.len(),
                many.iter().take(6).copied().collect::<Vec<_>>().join(", ")
            )),
        }
    }

    fn texture_start_scan(&mut self, asset: String) -> String {
        if self.job.is_some() {
            return "err: busy: a job is already running".into();
        }
        if let Some(i) = self.assets.iter().position(|a| a.path == asset) {
            self.selected_asset = Some(i);
        }
        self.textures.asset = None;
        self.textures.slots.clear();
        self.textures.payload = None;
        self.textures.selected_slot = None;
        self.textures.preview = None;
        self.textures.preview_handle = None;
        self.textures.preview_error = None;
        self.textures.view_error = None;
        self.textures.loading = true;
        self.textures.status = format!("scanning {asset}...");
        let media = self.media.clone();
        let label = format!("scanning textures in {asset}");
        let asset_event = asset.clone();
        self.start_job(label, false, move |tx| {
            let event = match texture_edit::read_asset_payload(&media, &asset_event) {
                Ok(payload) => {
                    let slots = texture_edit::inspect_payload(&payload);
                    TextureEvent::Scanned {
                        asset: asset_event,
                        payload: Arc::new(payload),
                        slots,
                    }
                }
                Err(e) => TextureEvent::Failed {
                    action: format!("scan {asset_event}"),
                    error: e.to_string(),
                },
            };
            let _ = tx.send(Msg::Texture(Box::new(event)));
        });
        format!("scanning {asset}...")
    }

    fn texture_start_preview(&mut self, slot: usize, detail: usize) -> String {
        if self.job.is_some() {
            return "err: busy: a job is already running".into();
        }
        let Some(payload) = self.textures.payload.clone() else {
            return "err: no textures scanned; run Scan textures first".into();
        };
        let Some(info) = self.textures.slots.get(slot).cloned() else {
            return format!(
                "err: texture slot {slot} out of range ({} scanned)",
                self.textures.slots.len()
            );
        };
        self.textures.selected_slot = Some(slot);
        self.textures.preview = None;
        self.textures.preview_handle = None;
        self.textures.preview_error = None;
        self.textures.view_error = None;
        self.textures.loading = true;
        self.textures.status = format!(
            "decoding preview for slot {slot} ({}, {}x{})...",
            info.format, info.width, info.height
        );
        let name = self.textures.asset.clone().unwrap_or_default();
        self.start_job(
            format!("previewing texture slot {slot} in {name}"),
            false,
            move |tx| {
                let event = match info
                    .dds(&payload)
                    .and_then(|bytes| dds::preview(bytes, detail))
                {
                    Ok(image) => TextureEvent::Preview { slot, image },
                    Err(e) => TextureEvent::Failed {
                        action: format!("preview slot {slot}"),
                        error: e.to_string(),
                    },
                };
                let _ = tx.send(Msg::Texture(Box::new(event)));
            },
        );
        format!("loading preview for slot {slot}...")
    }

    fn texture_start_export(&mut self, slot: usize, path: PathBuf) -> String {
        if self.job.is_some() {
            return "err: busy: a job is already running".into();
        }
        let Some(payload) = self.textures.payload.clone() else {
            return "err: no textures scanned; run Scan textures first".into();
        };
        let Some(info) = self.textures.slots.get(slot).cloned() else {
            return format!("err: texture slot {slot} out of range");
        };
        let path_string = path.display().to_string();
        self.textures.loading = true;
        self.textures.status = format!("exporting slot {slot} to {path_string}...");
        self.start_job(format!("exporting texture slot {slot}"), false, move |tx| {
            let event = match texture_edit::export_dds(&payload, &info, &path) {
                Ok(bytes) => TextureEvent::Exported {
                    slot,
                    path: path_string,
                    bytes,
                },
                Err(e) => TextureEvent::Failed {
                    action: format!("export slot {slot}"),
                    error: e.to_string(),
                },
            };
            let _ = tx.send(Msg::Texture(Box::new(event)));
        });
        format!("exporting slot {slot}...")
    }

    fn texture_start_import(&mut self, slot: usize, image_path: PathBuf) -> String {
        if self.job.is_some() {
            return "err: busy: a job is already running".into();
        }
        let Some(asset) = self.textures.asset.clone() else {
            return "err: no textures scanned; run Scan textures first".into();
        };
        if self.textures.payload.is_none() {
            return "err: no texture payload loaded".into();
        }
        let Some(info) = self.textures.slots.get(slot) else {
            return format!("err: texture slot {slot} out of range");
        };
        if !info.can_replace {
            return format!(
                "err: slot {slot} cannot be replaced: {}",
                info.reason.as_deref().unwrap_or("unsupported target")
            );
        }
        let media = self.media.clone();
        let detail = self.textures.detail;
        let image_name = image_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| image_path.display().to_string());
        let asset_event = asset.clone();
        self.textures.loading = true;
        self.textures.selected_slot = Some(slot);
        self.textures.status = format!(
            "importing {image_name} into existing slot {slot} of {asset} and writing the asset..."
        );
        self.start_job(
            format!("replacing texture slot {slot} in {asset} with {image_name}"),
            false,
            move |tx| {
                let mut progress = |label: &str, done: u64, total: u64| {
                    let _ = tx.send(Msg::Progress {
                        label: label.to_string(),
                        done,
                        total,
                    });
                };
                let event = match texture_edit::apply_texture_image_with_progress(
                    &media,
                    &asset_event,
                    slot,
                    &image_path,
                    &mut progress,
                ) {
                    Ok(outcome) => {
                        let (preview, preview_error) = match outcome
                            .slots
                            .get(slot)
                            .ok_or_else(|| "updated slot metadata is missing".to_string())
                            .and_then(|info| {
                                info.dds(&outcome.payload)
                                    .map_err(|e| e.to_string())
                                    .and_then(|bytes| {
                                        dds::preview(bytes, detail).map_err(|e| e.to_string())
                                    })
                            }) {
                            Ok(image) => (Some(image), None),
                            Err(e) => (None, Some(e)),
                        };
                        TextureEvent::Applied {
                            slot,
                            report: outcome.report,
                            payload: Arc::new(outcome.payload),
                            slots: outcome.slots,
                            preview,
                            preview_error,
                        }
                    }
                    Err(e) => TextureEvent::Failed {
                        action: format!("import slot {slot}"),
                        error: e.to_string(),
                    },
                };
                let _ = tx.send(Msg::Texture(Box::new(event)));
            },
        );
        format!("importing {image_name} into existing slot {slot} of {asset}...")
    }

    pub(crate) fn texture_event(&mut self, event: TextureEvent) {
        match event {
            TextureEvent::Scanned {
                asset,
                payload,
                slots,
            } => {
                let total = slots.len();
                let replaceable = slots.iter().filter(|s| s.can_replace).count();
                self.textures.asset = Some(asset.clone());
                self.textures.payload = Some(payload);
                self.textures.slots = slots;
                self.textures.selected_slot = None;
                self.textures.preview = None;
                self.textures.preview_handle = None;
                self.textures.preview_error = None;
                self.textures.view_error = None;
                self.textures.loading = false;
                self.textures.status =
                    format!("{asset}: {total} DDS slots, {replaceable} replaceable (DXT1/DXT5)");
                self.log(format!("textures: {}", self.textures.status));
            }
            TextureEvent::Preview { slot, image } => {
                self.textures.selected_slot = Some(slot);
                self.textures.status = format!(
                    "slot {slot}: {}x{} {}, mip {}, step {}{}",
                    image.width,
                    image.height,
                    image.format,
                    image.level,
                    image.step,
                    if image.is_reduced() {
                        " (reduced preview)"
                    } else {
                        ""
                    }
                );
                self.textures.preview = Some(image);
                self.textures.preview_handle = None;
                self.textures.preview_error = None;
                self.textures.view_error = None;
                self.textures.loading = false;
                self.log(format!("textures: {}", self.textures.status));
            }
            TextureEvent::Exported { slot, path, bytes } => {
                self.textures.loading = false;
                self.textures.status =
                    format!("exported current slot {slot} DDS to {path} ({bytes} bytes)");
                self.log(format!("textures: {}", self.textures.status));
            }
            TextureEvent::Applied {
                slot,
                report,
                payload,
                slots,
                preview,
                preview_error,
            } => {
                let summary = format!(
                    "replaced existing slot {} in {} with {} ({} -> {} asset bytes, {} following shifted{})",
                    report.slot,
                    report.asset,
                    report.format,
                    human(report.old_asset_bytes),
                    human(report.new_asset_bytes),
                    report.shifted_entries,
                    if report.in_place { ", in place" } else { "" }
                );
                self.textures.asset = Some(report.asset.clone());
                self.textures.payload = Some(payload);
                self.textures.slots = slots;
                self.textures.selected_slot = Some(slot);
                self.textures.preview = preview;
                self.textures.preview_handle = None;
                self.textures.preview_error = preview_error.clone();
                self.textures.view_error = None;
                self.textures.loading = false;
                self.textures.status = format!("{summary}; backup {}", report.backup_pak.display());
                self.log(format!("textures: {summary}"));
                if let Some(error) = preview_error {
                    self.log(format!(
                        "textures: applied, but preview refresh failed: {error}"
                    ));
                }
                if let Some(path) = &report.backup_manifest {
                    self.log(format!("textures: manifest backup {}", path.display()));
                }
                let keep = self
                    .selected_asset
                    .and_then(|i| self.assets.get(i))
                    .map(|a| a.path.clone());
                self.refresh_assets();
                if let Some(path) = keep {
                    if let Some(i) = self.assets.iter().position(|a| a.path == path) {
                        self.selected_asset = Some(i);
                    }
                }
                self.invalidate_map_textures();
            }
            TextureEvent::Failed { action, error } => {
                self.textures.loading = false;
                if action.starts_with("preview slot") {
                    self.textures.preview = None;
                    self.textures.preview_error = Some(error.clone());
                }
                self.textures.status = format!("error: {action}: {error}");
                self.log(format!("textures: {}", self.textures.status));
            }
        }
    }

    fn texture_slots_text(&self) -> String {
        let Some(asset) = &self.textures.asset else {
            return if self.textures.loading {
                format!("busy: {}", self.textures.status)
            } else {
                "no texture slots scanned".into()
            };
        };
        let mut lines = vec![format!(
            "{asset}: {} DDS slots (selected: {})",
            self.textures.slots.len(),
            self.textures
                .selected_slot
                .map_or_else(|| "-".into(), |i| i.to_string())
        )];
        for slot in &self.textures.slots {
            lines.push(format!(
                "{} {} {}x{} {} bytes {}",
                slot.index,
                slot.format,
                slot.width,
                slot.height,
                slot.len,
                if slot.can_replace {
                    "replaceable".to_string()
                } else {
                    format!(
                        "view-only: {}",
                        slot.reason.as_deref().unwrap_or("unsupported target")
                    )
                }
            ));
        }
        if self.textures.loading {
            lines.push(format!("status: {}", self.textures.status));
        }
        lines.join("\n")
    }

    pub(crate) fn texture_control(&mut self, cmd: &str, rest: &[String]) -> Option<String> {
        if !matches!(
            cmd,
            "texscan" | "texslots" | "texpreview" | "texexport" | "texapply"
        ) {
            return None;
        }
        self.tab = Tab::Textures;
        Some(match cmd {
            "texscan" => {
                let query = trimmed_join(rest);
                match self.texture_resolve_asset(&query) {
                    Ok(asset) => self.texture_start_scan(asset),
                    Err(e) => format!("err: {e}"),
                }
            }
            "texslots" => self.texture_slots_text(),
            "texpreview" => {
                let Some(arg) = rest.first() else {
                    return Some("err: usage: texpreview <slot>".into());
                };
                match arg.parse::<usize>() {
                    Ok(slot) => self.texture_start_preview(slot, self.textures.detail),
                    Err(_) => "err: usage: texpreview <slot>".into(),
                }
            }
            "texexport" => {
                let Some(slot) = rest.first().and_then(|s| s.parse::<usize>().ok()) else {
                    return Some("err: usage: texexport <slot> <path>".into());
                };
                let Some(path) = path_arg(&rest[1..]) else {
                    return Some("err: usage: texexport <slot> <path>".into());
                };
                self.texture_start_export(slot, path)
            }
            "texapply" => {
                let Some(slot) = rest.first().and_then(|s| s.parse::<usize>().ok()) else {
                    return Some("err: usage: texapply <slot> <image path>".into());
                };
                let Some(path) = path_arg(&rest[1..]) else {
                    return Some("err: usage: texapply <slot> <image path>".into());
                };
                self.texture_start_import(slot, path)
            }
            _ => unreachable!(),
        })
    }

    pub(crate) fn texture_ui(&mut self, ui: &mut egui::Ui, idle: bool) {
        ui.heading("Textures");
        ui.label(
            "Pick asset -> Scan textures -> pick entry -> Import image (PNG/JPG/DDS/TGA/BMP) \
             -> applies the replacement to the game.",
        );
        ui.label(
            "Imports replace only the chosen existing DDS slot in its repacked asset \
             (backup kept). No new texture resources are created.",
        );
        ui.label("Export DDS saves the current slot bytes, stock until you import a replacement.");
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label("asset filter:");
            ui.add(
                egui::TextEdit::singleline(&mut self.asset_filter)
                    .desired_width(300.0)
                    .hint_text("characters/death"),
            );
        });
        let filter = self.asset_filter.to_lowercase();
        let rows: Vec<usize> = self
            .assets
            .iter()
            .enumerate()
            .filter(|(_, a)| filter.is_empty() || a.path.to_lowercase().contains(&filter))
            .map(|(i, _)| i)
            .take(300)
            .collect();
        let mut selected_row = None;
        egui::ScrollArea::vertical()
            .id_salt("texture_asset_rows")
            .max_height(130.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for i in rows {
                    let row = &self.assets[i];
                    if ui
                        .selectable_label(self.selected_asset == Some(i), &row.path)
                        .clicked()
                    {
                        selected_row = Some(i);
                    }
                }
            });
        if let Some(i) = selected_row {
            self.selected_asset = Some(i);
        }
        let selected_asset = self
            .selected_asset
            .and_then(|i| self.assets.get(i))
            .map(|a| a.path.clone());
        let mut scan_clicked = false;
        ui.horizontal(|ui| {
            scan_clicked = ui
                .add_enabled(
                    idle && selected_asset.is_some(),
                    egui::Button::new("Scan textures"),
                )
                .clicked();
            if let Some(asset) = &selected_asset {
                ui.label(format!("selected asset: {asset}"));
            } else {
                ui.label("select a manifest asset above");
            }
            if self.textures.asset.is_some()
                && self.textures.asset != selected_asset
                && self.textures.asset.is_some()
            {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "shown slots belong to the scanned asset",
                );
            }
        });
        ui.separator();

        let mut preview_clicked = None;
        let mut export_clicked = None;
        let mut import_clicked = None;
        if let Some(asset) = self.textures.asset.clone() {
            ui.label(format!(
                "Existing DDS slots in {asset} ({}): click an index to preview",
                self.textures.slots.len()
            ));
            if self.textures.slots.is_empty() {
                ui.label("No DDS slots found in this asset.");
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("texture_slot_rows")
                    .max_height(150.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Grid::new("texture_slot_table")
                            .striped(true)
                            .num_columns(5)
                            .show(ui, |ui| {
                                ui.strong("#");
                                ui.strong("size");
                                ui.strong("format");
                                ui.strong("bytes");
                                ui.strong("edit");
                                ui.end_row();
                                for slot in &self.textures.slots {
                                    if ui
                                        .selectable_label(
                                            self.textures.selected_slot == Some(slot.index),
                                            slot.index.to_string(),
                                        )
                                        .clicked()
                                    {
                                        preview_clicked = Some(slot.index);
                                    }
                                    ui.label(format!("{}x{}", slot.width, slot.height));
                                    ui.label(&slot.format);
                                    ui.label(human(slot.len as u64));
                                    if slot.can_replace {
                                        ui.label("replaceable (DXT1/DXT5)");
                                    } else {
                                        ui.label("view only").on_hover_text(
                                            slot.reason.as_deref().unwrap_or("unsupported target"),
                                        );
                                    }
                                    ui.end_row();
                                }
                            });
                    });
            }
            ui.add_space(4.0);
            let selected = self
                .textures
                .selected_slot
                .and_then(|i| self.textures.slots.get(i))
                .cloned();
            if let Some(slot) = selected {
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "slot {}: {}x{} {}",
                        slot.index, slot.width, slot.height, slot.format
                    ));
                    if ui
                        .add_enabled(idle, egui::Button::new("Export DDS..."))
                        .clicked()
                    {
                        export_clicked = Some(slot.index);
                    }
                    let import = ui
                        .add_enabled(
                            idle && slot.can_replace,
                            egui::Button::new("Import image... (replace + apply)"),
                        )
                        .on_disabled_hover_text(
                            slot.reason
                                .as_deref()
                                .unwrap_or("replacement stays DXT1/DXT5 only"),
                        );
                    if import.clicked() {
                        import_clicked = Some(slot.index);
                    }
                });
                if !slot.can_replace {
                    ui.label(format!(
                        "This slot is preview/export only: {}",
                        slot.reason.as_deref().unwrap_or("unsupported target")
                    ));
                }
            } else if !self.textures.slots.is_empty() {
                ui.label("Pick an entry above to preview, export or import into it.");
            }
        }
        if self.textures.loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(&self.textures.status);
            });
        } else {
            ui.label(&self.textures.status);
        }
        ui.separator();

        let previous_mode = self.textures.view_mode;
        let previous_detail = self.textures.detail;
        let mut mode = previous_mode;
        let mut detail = previous_detail;
        ui.horizontal(|ui| {
            ui.label("view:");
            ui.selectable_value(&mut mode, dds::PreviewMode::Color, "Color");
            ui.selectable_value(&mut mode, dds::PreviewMode::Opaque, "Opaque");
            ui.selectable_value(&mut mode, dds::PreviewMode::Alpha, "Alpha only");
            ui.separator();
            ui.label("detail:");
            egui::ComboBox::from_id_salt("texture_preview_detail")
                .selected_text(format!("{detail}px max"))
                .show_ui(ui, |ui| {
                    for size in [512usize, 1024, 2048] {
                        ui.add_enabled_ui(idle, |ui| {
                            ui.selectable_value(&mut detail, size, format!("{size}px max"));
                        });
                    }
                });
        });
        if self.textures.view_mode != mode {
            self.textures.view_mode = mode;
            self.textures.preview_handle = None;
            self.textures.view_error = None;
        }
        let mut detail_reload = None;
        if self.textures.detail != detail {
            self.textures.detail = detail;
            self.textures.preview_handle = None;
            self.textures.view_error = None;
            if idle {
                detail_reload = self.textures.selected_slot;
            }
        }

        if self.textures.preview_handle.is_none() && self.textures.view_error.is_none() {
            if let Some(image) = &self.textures.preview {
                match image.rgba(self.textures.view_mode) {
                    Ok(rgba) => {
                        let color = egui::ColorImage::from_rgba_unmultiplied(
                            [image.width, image.height],
                            &rgba,
                        );
                        self.textures.preview_handle = Some(ui.ctx().load_texture(
                            format!(
                                "texture_preview_{}_{:?}",
                                self.textures.selected_slot.unwrap_or(0),
                                self.textures.view_mode
                            ),
                            color,
                            egui::TextureOptions::NEAREST,
                        ));
                    }
                    Err(e) => self.textures.view_error = Some(e.to_string()),
                }
            }
        }
        if let Some(error) = &self.textures.preview_error {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!("Preview unavailable: {error}"),
            );
        } else if let Some(error) = &self.textures.view_error {
            ui.colored_label(ui.visuals().warn_fg_color, error);
        } else if let (Some(image), Some(handle)) =
            (&self.textures.preview, &self.textures.preview_handle)
        {
            ui.label(format!(
                "{}x{} · {} · mip {}{}",
                image.width,
                image.height,
                image.format,
                image.level,
                if image.is_reduced() {
                    " · reduced preview"
                } else {
                    ""
                }
            ));
            let scale = (480.0 / image.width.max(image.height) as f32).clamp(1.0, 4.0);
            egui::ScrollArea::both()
                .id_salt("texture_preview_scroll")
                .max_height(480.0)
                .show(ui, |ui| {
                    ui.add(egui::Image::new(egui::load::SizedTexture::new(
                        handle.id(),
                        egui::vec2(image.width as f32 * scale, image.height as f32 * scale),
                    )));
                });
            if image.alpha.is_none() {
                ui.label("Alpha only is unavailable for an opaque texture.");
            }
        } else if self.textures.asset.is_some() && !self.textures.loading {
            ui.label("Pick an entry to decode its RGBA preview.");
        }

        if scan_clicked {
            if let Some(asset) = selected_asset {
                self.texture_start_scan(asset);
            }
        }
        if let Some(slot) = preview_clicked {
            let detail = self.textures.detail;
            self.texture_start_preview(slot, detail);
        }
        if let Some(slot) = export_clicked {
            if let Some(info) = self.textures.slots.get(slot) {
                let file_name =
                    format!("texture_{}_{}x{}.dds", info.index, info.width, info.height);
                if let Some(path) = rfd::FileDialog::new()
                    .set_title(format!("Export texture slot {slot} (current bytes)"))
                    .add_filter("DDS", &["dds"])
                    .set_file_name(file_name)
                    .save_file()
                {
                    self.texture_start_export(slot, path);
                }
            }
        }
        if let Some(slot) = import_clicked {
            if let Some(path) = rfd::FileDialog::new()
                .set_title(format!("Replace existing texture slot {slot} from image"))
                .add_filter(
                    "Images (PNG, JPEG, TGA, BMP, DDS)",
                    &["png", "jpg", "jpeg", "dds", "tga", "bmp"],
                )
                .pick_file()
            {
                self.texture_start_import(slot, path);
            }
        }
        if let Some(slot) = detail_reload {
            self.texture_start_preview(slot, self.textures.detail);
        }
    }
}
