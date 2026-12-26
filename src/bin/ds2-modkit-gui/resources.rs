use std::io::Write;
use std::path::{Path, PathBuf};

use eframe::egui;

use ds2_modkit::pack::obp_table::{self, Member, Table, Variant};
use ds2_modkit::pack::{manifest, upak};

use crate::app::{human, App, Tab};
use crate::job::Msg;

#[derive(Default)]
pub(crate) struct ResourceUi {
    /// The asset whose table is currently shown (may differ from the selected row).
    asset: Option<String>,
    table: Option<Table>,
    member_filter: String,
    selected_member: Option<usize>,
    status: String,
    log: Vec<String>,
    loading: bool,
}

pub(crate) enum ResourceEvent {
    ScanDone {
        asset: String,
        table: Result<Table, String>,
    },
    ExtractDone {
        asset: String,
        member: usize,
        name: String,
        outcome: Result<PathBuf, String>,
    },
}

const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<ResourceEvent>();
};

fn trimmed_join(parts: &[String]) -> String {
    parts.join(" ").trim().trim_matches('"').trim().to_string()
}

fn path_arg(parts: &[String]) -> Option<PathBuf> {
    let path = trimmed_join(parts);
    (!path.is_empty()).then(|| PathBuf::from(path))
}

fn member_matches(member: &Member, filter: &str) -> bool {
    if filter.is_empty() {
        return true;
    }
    let file_name = obp_table::member_file_name(member).to_lowercase();
    let extension = obp_table::extension(member.type_id);
    file_name.contains(filter) || extension.contains(filter) || member.type_id.to_string() == filter
}

fn resource_carve(media: &Path, asset: &str) -> Result<Vec<u8>, String> {
    // shortcut: the whole compressed asset is carved per operation; switch to
    // header-only/range reads if multi-gigabyte resource browsing becomes common.
    let manifest_bytes = std::fs::read(media.join("manifest.bin"))
        .map_err(|e| format!("manifest.bin read failed: {e}"))?;
    let manifest = manifest::parse(&manifest_bytes).map_err(|e| e.to_string())?;
    let entry = manifest
        .find(asset)
        .ok_or_else(|| format!("asset not found in manifest: {asset}"))?;
    upak::carve(media, &manifest, entry).map_err(|e| e.to_string())
}

fn resource_extract_to_folder(
    media: &Path,
    asset: &str,
    index: usize,
    out_dir: &Path,
) -> Result<PathBuf, String> {
    let bytes = resource_carve(media, asset)?;
    let table = obp_table::parse(&bytes).map_err(|e| e.to_string())?;
    let member = table.members.get(index).ok_or_else(|| {
        format!(
            "member index {index} out of range ({} members)",
            table.members.len()
        )
    })?;
    let payload = obp_table::extract_member(&bytes, &table, index).map_err(|e| e.to_string())?;
    // Drop the carved asset before writing; the table and payload own their data.
    drop(bytes);

    for _ in 0..10_000 {
        let target = obp_table::export_destination(out_dir, member).map_err(|e| e.to_string())?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create output folder failed: {e}"))?;
        }
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(mut file) => {
                if let Err(error) = file.write_all(&payload).and_then(|_| file.flush()) {
                    drop(file);
                    let _ = std::fs::remove_file(&target);
                    return Err(format!("write failed: {error}"));
                }
                return Ok(target);
            }
            // Another writer won this name between the existence check and
            // create_new: pick the next free collision suffix.
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("create file failed: {error}")),
        }
    }
    Err("could not find a free export file name".into())
}

impl App {
    fn resource_resolve_asset(&self, query: &str) -> Result<String, String> {
        let query = query.trim().trim_matches('"').trim();
        if query.is_empty() {
            return Err("usage: resscan <asset>".into());
        }
        let needle = query.replace('\\', "/").to_lowercase();
        if let Some(row) = self
            .assets
            .iter()
            .find(|a| a.path.replace('\\', "/").to_lowercase() == needle)
        {
            return Ok(row.path.clone());
        }
        let matches: Vec<&str> = self
            .assets
            .iter()
            .filter(|a| a.path.replace('\\', "/").to_lowercase().contains(&needle))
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

    fn resource_start_scan(&mut self, asset: String) -> String {
        if self.job.is_some() {
            return "err: busy: a job is already running".into();
        }
        if let Some(i) = self.assets.iter().position(|a| a.path == asset) {
            self.selected_asset = Some(i);
        }
        self.resources.asset = None;
        self.resources.table = None;
        self.resources.selected_member = None;
        self.resources.member_filter.clear();
        self.resources.log.clear();
        self.resources.loading = true;
        let reply = format!("scanning {asset}...");
        self.resources.status = reply.clone();
        let media = self.media.clone();
        let label = format!("scanning resources in {asset}");
        self.start_job(label, false, move |tx| {
            let table = resource_carve(&media, &asset)
                .and_then(|bytes| obp_table::parse(&bytes).map_err(|e| e.to_string()));
            let _ = tx.send(Msg::Resource(Box::new(ResourceEvent::ScanDone {
                asset,
                table,
            })));
        });
        reply
    }

    fn resource_start_extract(&mut self, index: usize, out_dir: PathBuf) -> String {
        if self.job.is_some() {
            return "err: busy: a job is already running".into();
        }
        let Some(asset) = self.resources.asset.clone() else {
            return "err: no resources scanned; use resscan <asset>".into();
        };
        let Some(member) = self
            .resources
            .table
            .as_ref()
            .and_then(|table| table.members.get(index))
        else {
            let count = self
                .resources
                .table
                .as_ref()
                .map(|table| table.members.len())
                .unwrap_or(0);
            return format!("err: member index {index} out of range ({count} members)");
        };
        let name = obp_table::member_file_name(member);
        self.resources.selected_member = Some(index);
        self.resources.loading = true;
        let reply = format!(
            "extracting {name} (#{index}) from {asset} to {}...",
            out_dir.display()
        );
        self.resources.status = reply.clone();
        let media = self.media.clone();
        let label = format!("extracting resource {name} from {asset}");
        let event_asset = asset.clone();
        let event_name = name.clone();
        self.start_job(label, false, move |tx| {
            let outcome = resource_extract_to_folder(&media, &event_asset, index, &out_dir);
            let _ = tx.send(Msg::Resource(Box::new(ResourceEvent::ExtractDone {
                asset: event_asset,
                member: index,
                name: event_name,
                outcome,
            })));
        });
        reply
    }

    pub(crate) fn resource_event(&mut self, event: ResourceEvent) {
        match event {
            ResourceEvent::ScanDone { asset, table } => {
                self.resources.loading = false;
                match table {
                    Ok(table) => {
                        let count = table.members.len();
                        let summary = format!(
                            "{asset}: {count} members, {}, compressed {}, unpacked {}",
                            table.variant.label(),
                            human(table.compressed_size),
                            human(table.unpacked_size)
                        );
                        self.resources.selected_member = None;
                        self.resources.table = Some(table);
                        self.resources.asset = Some(asset.clone());
                        self.resources.status = summary.clone();
                        self.resources
                            .log
                            .push(format!("scanned {asset}: {count} members"));
                        self.log(format!("resources: {summary}"));
                    }
                    Err(error) => {
                        self.resources.status = format!("scan failed: {error}");
                        self.resources.log.push(format!("scan failed: {error}"));
                        self.log(format!("resources: scan failed: {error}"));
                    }
                }
            }
            ResourceEvent::ExtractDone {
                asset,
                member,
                name,
                outcome,
            } => {
                self.resources.loading = false;
                match outcome {
                    Ok(path) => {
                        let line =
                            format!("{asset}: extracted #{member} {name} -> {}", path.display());
                        self.resources.status =
                            format!("extracted #{member} {name} -> {}", path.display());
                        self.resources.log.push(line.clone());
                        self.log(format!("resources: {line}"));
                    }
                    Err(error) => {
                        let line = format!("{asset}: extract #{member} {name} failed: {error}");
                        self.resources.status = format!("extract #{member} {name} failed: {error}");
                        self.resources.log.push(line.clone());
                        self.log(format!("resources: {line}"));
                    }
                }
            }
        }
    }

    fn resource_list_text(&self, filter: &str) -> String {
        let (Some(asset), Some(table)) = (&self.resources.asset, &self.resources.table) else {
            return "err: no resources scanned; use resscan <asset>".into();
        };
        let rows: Vec<usize> = table
            .members
            .iter()
            .enumerate()
            .filter(|(_, member)| member_matches(member, filter))
            .map(|(index, _)| index)
            .collect();
        let mut lines: Vec<String> = rows
            .iter()
            .map(|&index| {
                let member = &table.members[index];
                format!(
                    "{index}\t{}\t{}\t{}\t{}",
                    member.type_id,
                    obp_table::extension(member.type_id),
                    member.size,
                    member.name
                )
            })
            .collect();
        lines.push(format!(
            "asset={asset} members={} matched={}",
            table.members.len(),
            rows.len()
        ));
        lines.join("\n")
    }

    fn resource_status_text(&self) -> String {
        let variant = match self.resources.table.as_ref().map(|table| table.variant) {
            Some(Variant::SingleStream) => "single-stream",
            Some(Variant::ChunkPerMember) => "chunk-per-member",
            None => "none",
        };
        let count = self
            .resources
            .table
            .as_ref()
            .map(|table| table.members.len())
            .unwrap_or(0);
        let asset = self.resources.asset.as_deref().unwrap_or("none");
        let selected = self
            .resources
            .selected_member
            .map(|index| index.to_string())
            .unwrap_or_else(|| "-".into());
        let status = if self.resources.status.is_empty() {
            "idle"
        } else {
            self.resources.status.as_str()
        };
        format!(
            "asset={asset} members={count} variant={variant} selected={selected} busy={} status={status}",
            if self.job.is_some() { "yes" } else { "no" }
        )
    }

    pub(crate) fn resource_control(&mut self, cmd: &str, rest: &[String]) -> Option<String> {
        if !matches!(cmd, "resscan" | "reslist" | "resextract" | "resstatus") {
            return None;
        }
        self.tab = Tab::Resources;
        Some(match cmd {
            "resscan" => {
                let query = trimmed_join(rest);
                match self.resource_resolve_asset(&query) {
                    Ok(asset) => self.resource_start_scan(asset),
                    Err(error) => format!("err: {error}"),
                }
            }
            "reslist" => {
                let filter = trimmed_join(rest).to_lowercase();
                self.resource_list_text(&filter)
            }
            "resextract" => {
                let Some(index) = rest.first().and_then(|s| s.parse::<usize>().ok()) else {
                    return Some("err: usage: resextract <member-index> <output-dir>".into());
                };
                let Some(dir) = path_arg(&rest[1..]) else {
                    return Some("err: usage: resextract <member-index> <output-dir>".into());
                };
                self.resource_start_extract(index, dir)
            }
            "resstatus" => self.resource_status_text(),
            _ => unreachable!(),
        })
    }

    pub(crate) fn resource_ui(&mut self, ui: &mut egui::Ui, idle: bool) {
        ui.heading("Resources");
        ui.label(
            "Read-only browser for the OBPK member table inside a manifest asset. \
             Extracted members are written to a folder you pick; existing files are never overwritten.",
        );
        ui.add_space(4.0);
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
            .id_salt("resource_asset_rows")
            .max_height(120.0)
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
                    egui::Button::new("Scan resources"),
                )
                .clicked();
            if let Some(asset) = &selected_asset {
                ui.label(format!("selected asset: {asset}"));
            } else {
                ui.label("select a manifest asset above");
            }
            if let (Some(selected), Some(scanned)) = (&selected_asset, &self.resources.asset) {
                if selected != scanned {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "shown members belong to the scanned asset",
                    );
                }
            }
        });
        ui.separator();
        let status = if self.resources.status.is_empty() {
            "Pick an asset, then Scan resources."
        } else {
            self.resources.status.as_str()
        };
        if self.resources.loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(status);
            });
        } else {
            ui.label(status);
        }

        let mut extract_index = None;
        if let Some(table) = self.resources.table.as_ref() {
            ui.separator();
            if let Some(asset) = &self.resources.asset {
                ui.label(format!("{asset}: {} members", table.members.len()));
            } else {
                ui.label(format!("{} members", table.members.len()));
            }
            ui.label(format!(
                "variant: {} | compressed {} | unpacked {}",
                table.variant.label(),
                human(table.compressed_size),
                human(table.unpacked_size)
            ));
            ui.horizontal(|ui| {
                ui.label("member filter:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.resources.member_filter)
                        .desired_width(240.0)
                        .hint_text("name or type (dds, 6)"),
                );
            });
            let member_filter = self.resources.member_filter.to_lowercase();
            let member_rows: Vec<usize> = table
                .members
                .iter()
                .enumerate()
                .filter(|(_, member)| member_matches(member, &member_filter))
                .map(|(index, _)| index)
                .take(2000)
                .collect();
            let mut selected_member = self.resources.selected_member;
            egui::ScrollArea::vertical()
                .id_salt("resource_member_rows")
                .max_height(250.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Grid::new("resource_member_table")
                        .striped(true)
                        .num_columns(4)
                        .show(ui, |ui| {
                            ui.strong("#");
                            ui.strong("name");
                            ui.strong("type");
                            ui.strong("size");
                            ui.end_row();
                            for &index in &member_rows {
                                let member = &table.members[index];
                                if ui
                                    .selectable_label(
                                        selected_member == Some(index),
                                        index.to_string(),
                                    )
                                    .clicked()
                                {
                                    selected_member = Some(index);
                                }
                                ui.label(obp_table::member_file_name(member));
                                ui.label(format!(
                                    "{} {}",
                                    member.type_id,
                                    obp_table::extension(member.type_id)
                                ));
                                ui.label(human(member.size));
                                ui.end_row();
                            }
                        });
                });
            self.resources.selected_member = selected_member;
            ui.horizontal(|ui| {
                ui.label(format!(
                    "{} shown / {} members",
                    member_rows.len(),
                    table.members.len()
                ));
                if member_rows.len() == 2000 {
                    ui.label("(first 2000; refine the filter)");
                }
            });
            if let Some(index) = self.resources.selected_member {
                if let Some(member) = table.members.get(index) {
                    ui.separator();
                    ui.strong(obp_table::member_file_name(member));
                    ui.label(format!(
                        "type {} ({}) | {} ({} bytes) | payload offset {} | index {}",
                        member.type_id,
                        obp_table::extension(member.type_id),
                        human(member.size),
                        member.size,
                        member.offset,
                        index
                    ));
                    if let Some(chunk) = member.chunk_offset {
                        ui.label(format!("chunk offset {chunk} ({chunk:#x})"));
                    }
                    if ui
                        .add_enabled(idle, egui::Button::new("Extract selected to folder..."))
                        .clicked()
                    {
                        extract_index = Some(index);
                    }
                }
            } else if !member_rows.is_empty() {
                ui.label("Pick a member to see its type and size.");
            }
        } else {
            ui.separator();
            ui.label("Pick an asset, then Scan resources to list its OBPK members.");
        }

        if !self.resources.log.is_empty() {
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt("resource_log")
                .max_height(100.0)
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in &self.resources.log {
                        ui.monospace(line);
                    }
                });
        }

        if scan_clicked {
            if let Some(asset) = selected_asset {
                let reply = self.resource_start_scan(asset);
                if reply.starts_with("err:") {
                    self.resources.status = reply;
                    self.resources.loading = false;
                }
            }
        }
        if let Some(index) = extract_index {
            let name = self
                .resources
                .table
                .as_ref()
                .and_then(|table| table.members.get(index))
                .map(obp_table::member_file_name)
                .unwrap_or_else(|| format!("#{index}"));
            if let Some(dir) = rfd::FileDialog::new()
                .set_title(format!("Extract {name} to folder"))
                .pick_folder()
            {
                let reply = self.resource_start_extract(index, dir);
                if reply.starts_with("err:") {
                    self.resources.status = reply;
                    self.resources.loading = false;
                }
            }
        }
    }
}
