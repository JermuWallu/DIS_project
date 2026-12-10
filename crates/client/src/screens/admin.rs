//! Admin world editor (Part 1 Fig 4, SPEC S4): spawn, edit and delete world entities on the
//! selected realm. Every change is written to that realm's primary and audited there. Below it,
//! the database cluster status of the region (refreshed every 3 s).

use std::time::{Duration, Instant};

use common::api::{
    ClusterGroup, EditEntityRequest, RealmStatus, RegionInfo, Sourced, SpawnEntityRequest,
    WorldEntity,
};
use common::static_data::{ENTITY_TEMPLATES, ZONES};
use eframe::egui::{self, RichText};

use crate::api::Api;
use crate::task::{Task, take};
use crate::theme;

/// An entity being edited in place: `(entity id, zone, level text)`.
type EditRow = (i64, String, String);

/// State of the world editor.
pub struct AdminScreen {
    regions: Vec<RegionInfo>,
    region: usize,
    realms: Vec<RealmStatus>,
    realm: usize,
    entities: Option<Sourced<Vec<WorldEntity>>>,
    template: usize,
    zone: usize,
    level: String,
    editing: Option<EditRow>,
    message: Option<(bool, String)>,
    t_regions: Option<Task<Vec<RegionInfo>>>,
    t_realms: Option<Task<Vec<RealmStatus>>>,
    t_list: Option<Task<Sourced<Vec<WorldEntity>>>>,
    t_change: Option<Task<String>>,
    cluster: Vec<ClusterGroup>,
    cluster_error: Option<String>,
    last_cluster: Option<Instant>,
    t_cluster: Option<Task<Vec<ClusterGroup>>>,
}

/// How often the cluster status refreshes.
const CLUSTER_POLL: Duration = Duration::from_secs(3);

impl AdminScreen {
    /// Creates the editor and loads the regions.
    ///
    /// **Inputs:** `ctx`, `api`. **Output:** the screen.
    pub fn new(ctx: &egui::Context, api: &Api) -> AdminScreen {
        let a = api.clone();
        AdminScreen {
            regions: Vec::new(),
            region: 0,
            realms: Vec::new(),
            realm: 0,
            entities: None,
            template: 0,
            zone: 0,
            level: String::new(),
            editing: None,
            message: None,
            t_regions: Some(Task::spawn(ctx, move || a.regions())),
            t_realms: None,
            t_list: None,
            t_change: None,
            cluster: Vec::new(),
            cluster_error: None,
            last_cluster: None,
            t_cluster: None,
        }
    }

    /// The selected region's game-server URL and realm id.
    ///
    /// **Inputs:** `api`. **Output:** `(game, realm)` once loaded.
    fn target(&self, api: &Api) -> Option<(String, String)> {
        let region = self.regions.get(self.region)?;
        let realm = self.realms.get(self.realm)?;
        Some((api.game_url(region), realm.id.clone()))
    }

    /// Loads the realms of the selected region.
    ///
    /// **Inputs:** `ctx`, `api`. **Output:** none.
    fn load_realms(&mut self, ctx: &egui::Context, api: &Api) {
        if let Some(region) = self.regions.get(self.region) {
            let (a, game) = (api.clone(), api.game_url(region));
            self.t_realms = Some(Task::spawn(ctx, move || a.realms(&game)));
        }
    }

    /// Reloads the entity list of the selected realm.
    ///
    /// **Inputs:** `ctx`, `api`. **Output:** none.
    fn load_entities(&mut self, ctx: &egui::Context, api: &Api) {
        if let Some((game, realm)) = self.target(api) {
            let a = api.clone();
            self.t_list = Some(Task::spawn(ctx, move || a.entities(&game, &realm)));
        }
    }

    /// Collects finished requests.
    ///
    /// **Inputs:** `ctx`, `api`. **Output:** none.
    fn poll(&mut self, ctx: &egui::Context, api: &Api) {
        if let Some(r) = take(&mut self.t_regions) {
            match r {
                Ok(regions) => {
                    self.regions = regions;
                    self.load_realms(ctx, api);
                }
                Err(e) => self.message = Some((true, e)),
            }
        }
        if let Some(r) = take(&mut self.t_realms) {
            match r {
                Ok(realms) => {
                    self.realms = realms;
                    self.realm = 0;
                    self.load_entities(ctx, api);
                }
                Err(e) => self.message = Some((true, e)),
            }
        }
        if let Some(r) = take(&mut self.t_list) {
            match r {
                Ok(list) => self.entities = Some(list),
                Err(e) => self.message = Some((true, e)),
            }
        }
        if let Some(r) = take(&mut self.t_cluster) {
            match r {
                Ok(c) => {
                    self.cluster = c;
                    self.cluster_error = None;
                }
                Err(e) => self.cluster_error = Some(e),
            }
        }
        let due = self
            .last_cluster
            .is_none_or(|t| t.elapsed() >= CLUSTER_POLL);
        if due
            && self.t_cluster.is_none()
            && let Some(region) = self.regions.get(self.region)
        {
            self.last_cluster = Some(Instant::now());
            let (a, game) = (api.clone(), api.game_url(region));
            self.t_cluster = Some(Task::spawn(ctx, move || a.cluster(&game)));
        }
        ctx.request_repaint_after(CLUSTER_POLL);
        if let Some(r) = take(&mut self.t_change) {
            match r {
                Ok(msg) => {
                    self.message = Some((false, msg));
                    self.editing = None;
                    self.load_entities(ctx, api);
                }
                Err(e) => self.message = Some((true, e)),
            }
        }
    }

    /// Draws the editor.
    ///
    /// **Inputs:** `ui`, `api`. **Output:** none.
    pub fn show(&mut self, ui: &mut egui::Ui, api: &Api) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx, api);

        let (mut region, mut realm) = (self.region, self.realm);
        ui.horizontal(|ui| {
            ui.label(theme::title("World Editor"));
            if let Some(r) = self.realms.get(self.realm) {
                let color = if r.status == "online" {
                    theme::GREEN
                } else {
                    theme::AMBER
                };
                ui.label(
                    RichText::new(format!("Realm {} · {} characters", r.status, r.population))
                        .color(color),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let realm_name = self
                    .realms
                    .get(realm)
                    .map(|r| r.name.clone())
                    .unwrap_or_default();
                egui::ComboBox::from_id_salt("admin_realm")
                    .selected_text(format!("Realm: {realm_name}"))
                    .show_ui(ui, |ui| {
                        for (i, r) in self.realms.iter().enumerate() {
                            ui.selectable_value(&mut realm, i, &r.name);
                        }
                    });
                let region_name = self
                    .regions
                    .get(region)
                    .map(|r| r.name.clone())
                    .unwrap_or_default();
                egui::ComboBox::from_id_salt("admin_region")
                    .selected_text(format!("Region: {region_name}"))
                    .show_ui(ui, |ui| {
                        for (i, r) in self.regions.iter().enumerate() {
                            ui.selectable_value(&mut region, i, &r.name);
                        }
                    });
            });
        });
        if region != self.region {
            self.region = region;
            self.realms.clear();
            self.entities = None;
            self.load_realms(&ctx, api);
        } else if realm != self.realm {
            self.realm = realm;
            self.entities = None;
            self.load_entities(&ctx, api);
        }
        theme::message(ui, &self.message);
        ui.add_space(6.0);

        ui.columns(2, |cols| {
            self.spawn_card(&mut cols[0], &ctx, api);
            self.entities_card(&mut cols[1], &ctx, api);
        });
        ui.add_space(8.0);
        self.cluster_card(ui);
    }

    /// The "Database cluster status" strip: one card per group with each node's role and lag.
    ///
    /// **Inputs:** `ui`. **Output:** none.
    fn cluster_card(&self, ui: &mut egui::Ui) {
        theme::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(theme::section("🗄 Database cluster status"));
                ui.label(
                    RichText::new("refreshes every 3 s · try scripts/fail_realm.sh silverpine")
                        .small(),
                );
            });
            if let Some(e) = &self.cluster_error {
                ui.colored_label(theme::RED, e);
            }
            ui.horizontal_wrapped(|ui| {
                for g in &self.cluster {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_min_width(250.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&g.name).strong());
                            let color = match g.status.as_str() {
                                "healthy" => theme::GREEN,
                                "failover" => theme::AMBER,
                                _ => theme::RED,
                            };
                            ui.label(RichText::new(&g.status).color(color).strong());
                        });
                        for n in &g.nodes {
                            let color = if n.up {
                                egui::Color32::LIGHT_GRAY
                            } else {
                                theme::RED
                            };
                            let repl = match (&n.sync_state, n.lag_ms) {
                                (Some(s), Some(ms)) => format!(" · {s} · lag {ms} ms"),
                                _ if !n.up => " · DOWN".to_string(),
                                _ => String::new(),
                            };
                            ui.label(
                                RichText::new(format!("{} — {}{repl}", n.service, n.role))
                                    .small()
                                    .color(color),
                            );
                        }
                    });
                }
            });
        });
    }

    /// The "Spawn entity" form.
    ///
    /// **Inputs:** `ui`, `ctx`, `api`. **Output:** none.
    fn spawn_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, api: &Api) {
        theme::card(ui, |ui| {
            ui.label(theme::section("➕ Spawn entity"));
            egui::Grid::new("spawn")
                .num_columns(2)
                .spacing([16.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Template");
                    let t = ENTITY_TEMPLATES[self.template];
                    egui::ComboBox::from_id_salt("template")
                        .selected_text(format!("{} ({}, lvl {})", t.name, t.kind, t.base_level))
                        .show_ui(ui, |ui| {
                            for (i, t) in ENTITY_TEMPLATES.iter().enumerate() {
                                ui.selectable_value(
                                    &mut self.template,
                                    i,
                                    format!("{} ({}, lvl {})", t.name, t.kind, t.base_level),
                                );
                            }
                        });
                    ui.end_row();
                    ui.label("Zone");
                    egui::ComboBox::from_id_salt("zone")
                        .selected_text(ZONES[self.zone])
                        .show_ui(ui, |ui| {
                            for (i, z) in ZONES.iter().enumerate() {
                                ui.selectable_value(&mut self.zone, i, *z);
                            }
                        });
                    ui.end_row();
                    ui.label("Level");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.level)
                            .hint_text("template level")
                            .desired_width(80.0),
                    );
                    ui.end_row();
                });
            ui.add_space(6.0);
            let busy = self.t_change.is_some();
            if ui
                .add_enabled(
                    !busy,
                    egui::Button::new(RichText::new("Spawn in world").strong()),
                )
                .clicked()
                && let Some((game, realm)) = self.target(api)
            {
                let level = match self.level.trim() {
                    "" => None,
                    l => match l.parse() {
                        Ok(v) => Some(v),
                        Err(_) => {
                            self.message = Some((true, "Level must be a number".into()));
                            return;
                        }
                    },
                };
                let req = SpawnEntityRequest {
                    template_id: ENTITY_TEMPLATES[self.template].id,
                    zone: ZONES[self.zone].into(),
                    level,
                };
                let a = api.clone();
                self.t_change = Some(Task::spawn(ctx, move || {
                    a.spawn_entity(&game, &realm, &req).map(|e| {
                        format!(
                            "Spawned {} #{} on {}",
                            e.data.name, e.data.entity_id, e.source
                        )
                    })
                }));
            }
        });
    }

    /// The "Active world entities" table with Edit and Delete.
    ///
    /// **Inputs:** `ui`, `ctx`, `api`. **Output:** none.
    fn entities_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, api: &Api) {
        theme::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(theme::section("Active world entities"));
                if let Some(list) = &self.entities {
                    ui.label(RichText::new(format!("{} shown", list.data.len())).small());
                    theme::db_badge(ui, &list.source);
                }
            });
            let Some(list) = self.entities.clone() else {
                ui.spinner();
                return;
            };
            let busy = self.t_change.is_some();
            let mut start_edit = None;
            let mut save = None;
            let mut delete = None;
            egui::ScrollArea::vertical()
                .id_salt("entities")
                .max_height(420.0)
                .show(ui, |ui| {
                    egui::Grid::new("entities_grid")
                        .striped(true)
                        .num_columns(6)
                        .spacing([12.0, 6.0])
                        .show(ui, |ui| {
                            for h in ["ID", "ENTITY", "TYPE", "ZONE", "LVL", "BY"] {
                                ui.label(RichText::new(h).small().strong());
                            }
                            ui.label("");
                            ui.end_row();
                            for e in &list.data {
                                ui.label(RichText::new(format!("ent_{}", e.entity_id)).monospace());
                                ui.label(RichText::new(&e.name).strong());
                                ui.label(RichText::new(&e.kind).color(theme::BADGE));
                                match &mut self.editing {
                                    Some((id, zone, level)) if *id == e.entity_id => {
                                        egui::ComboBox::from_id_salt(("edit_zone", e.entity_id))
                                            .selected_text(zone.as_str())
                                            .show_ui(ui, |ui| {
                                                for z in ZONES {
                                                    ui.selectable_value(zone, z.to_string(), z);
                                                }
                                            });
                                        ui.add(
                                            egui::TextEdit::singleline(level).desired_width(40.0),
                                        );
                                        ui.label(&e.spawned_by_name);
                                        ui.horizontal(|ui| {
                                            if ui
                                                .add_enabled(!busy, egui::Button::new("Save"))
                                                .clicked()
                                            {
                                                save = Some((
                                                    e.entity_id,
                                                    zone.clone(),
                                                    level.clone(),
                                                ));
                                            }
                                        });
                                    }
                                    _ => {
                                        ui.label(&e.zone);
                                        ui.label(e.level.to_string());
                                        ui.label(&e.spawned_by_name);
                                        ui.horizontal(|ui| {
                                            if ui
                                                .add_enabled(!busy, egui::Button::new("Edit"))
                                                .clicked()
                                            {
                                                start_edit = Some((
                                                    e.entity_id,
                                                    e.zone.clone(),
                                                    e.level.to_string(),
                                                ));
                                            }
                                            let del = egui::Button::new(
                                                RichText::new("Delete").color(theme::RED),
                                            );
                                            if ui.add_enabled(!busy, del).clicked() {
                                                delete = Some((e.entity_id, e.name.clone()));
                                            }
                                        });
                                    }
                                }
                                ui.end_row();
                            }
                        });
                });
            ui.label(RichText::new("⚠ Deleting an entity removes it from the realm database for all players. Action is logged.").small());

            if let Some(row) = start_edit {
                self.editing = Some(row);
            }
            let Some((game, realm)) = self.target(api) else {
                return;
            };
            if let Some((id, zone, level)) = save {
                match level.trim().parse::<i32>() {
                    Ok(level) => {
                        let (a, req) = (
                            api.clone(),
                            EditEntityRequest {
                                zone: Some(zone),
                                level: Some(level),
                            },
                        );
                        self.t_change = Some(Task::spawn(ctx, move || {
                            a.edit_entity(&game, &realm, id, &req)
                                .map(|e| format!("Updated ent_{id} on {}", e.source))
                        }));
                    }
                    Err(_) => self.message = Some((true, "Level must be a number".into())),
                }
            } else if let Some((id, name)) = delete {
                let a = api.clone();
                self.t_change = Some(Task::spawn(ctx, move || {
                    a.delete_entity(&game, &realm, id)
                        .map(|()| format!("Deleted {name} (ent_{id})"))
                }));
            }
        });
    }
}
