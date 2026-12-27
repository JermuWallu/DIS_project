//! Admin world editor (Part 1 Fig 4, SPEC S4): a map of the selected realm's town, on which admins
//! place, change, move and delete people, monsters and things. Every change is written to that
//! realm's primary and audited there. Below it, the realm's backups ([`Backups`]) and the database
//! cluster status of the region.
//! The entities and the status are read again every 3 s.

use std::time::{Duration, Instant};

use common::api::{
    ClusterGroup, EditEntityRequest, RealmStatus, RegionInfo, Sourced, SpawnEntityRequest,
    WorldEntity,
};
use common::map::town;
use common::static_data::{ENTITY_TEMPLATES, EntityTemplate, NPC_ROLES, entity_template, npc_role};
use common::world_msg::EntityView;
use eframe::egui::{self, RichText};

use crate::api::Api;
use crate::screens::backups::Backups;
use crate::task::{Task, take};
use crate::theme;
use crate::town_map::{MapAction, Mark, TownMap};

/// What the form beside the map is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Subject {
    /// Nothing is chosen on the map.
    Nothing,
    /// A new entity for this tile.
    New((i32, i32)),
    /// An entity that is there.
    Existing(i64),
}

/// What is entered in the form.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Form {
    /// Empty: the template's name.
    name: String,
    level: String,
    /// Empty for everything but NPCs.
    npc_role: String,
}

impl Form {
    /// The form for something new. **Inputs:** `t` – its template. **Output:** the template's values.
    fn of_template(t: &EntityTemplate) -> Form {
        Form {
            name: String::new(),
            level: t.base_level.to_string(),
            npc_role: t.npc_role.unwrap_or_default().into(),
        }
    }

    /// The form of an entity that is there. **Inputs:** `e`. **Output:** its values.
    fn of_entity(e: &WorldEntity) -> Form {
        Form {
            name: e.name.clone(),
            level: e.level.to_string(),
            npc_role: e.npc_role.clone().unwrap_or_default(),
        }
    }

    /// Follows a change that somebody else has made, except where something was typed here.
    ///
    /// **Inputs:** `old`, `new` – the entity's values before and after. **Output:** none.
    fn follow(&mut self, old: Form, new: Form) {
        for (mine, old, new) in [
            (&mut self.name, old.name, new.name),
            (&mut self.level, old.level, new.level),
            (&mut self.npc_role, old.npc_role, new.npc_role),
        ] {
            if *mine == old {
                *mine = new;
            }
        }
    }

    /// The level as a number. **Inputs:** `self`. **Output:** it. **Errors:** the text to show.
    fn level(&self) -> Result<i32, String> {
        let level = self.level.trim().parse().ok();
        level
            .filter(|l| (1..=99).contains(l))
            .ok_or_else(|| "The level must be a number from 1 to 99".to_string())
    }

    /// The request that places something new.
    ///
    /// **Inputs:** `t` – template; `x`, `y` – tile. **Output:** the request. **Errors:** bad level.
    fn spawn(&self, t: &EntityTemplate, (x, y): (i32, i32)) -> Result<SpawnEntityRequest, String> {
        Ok(SpawnEntityRequest {
            template_id: t.id,
            x,
            y,
            name: Some(self.name.trim().to_string()).filter(|n| !n.is_empty()),
            level: Some(self.level()?),
            npc_role: t.npc_role.map(|_| self.npc_role.clone()),
        })
    }

    /// The request that changes what differs from an entity.
    ///
    /// **Inputs:** `e` – as it is now. **Output:** the request, or `None` if nothing is different.
    /// **Errors:** bad level.
    fn edit(&self, e: &WorldEntity) -> Result<Option<EditEntityRequest>, String> {
        let before = Form::of_entity(e);
        if *self == before {
            return Ok(None);
        }
        let level = self.level()?;
        Ok(Some(EditEntityRequest {
            place: None,
            name: (self.name != before.name).then(|| self.name.clone()),
            level: (level != e.level).then_some(level),
            npc_role: (self.npc_role != before.npc_role).then(|| self.npc_role.clone()),
        }))
    }
}

/// A change the server has made.
struct Done {
    /// What to tell the admin.
    text: String,
    /// The form has done its work. After a drag it stays open, with what was typed.
    close: bool,
}

/// An entity as the map draws it. **Inputs:** `e`. **Output:** the view.
fn view(e: &WorldEntity) -> EntityView {
    EntityView {
        entity_id: e.entity_id,
        template_id: e.template_id,
        name: e.name.clone(),
        x: e.x,
        y: e.y,
        level: e.level,
    }
}

/// State of the world editor.
pub struct AdminScreen {
    regions: Vec<RegionInfo>,
    region: usize,
    realms: Vec<RealmStatus>,
    realm: usize,
    entities: Option<Sourced<Vec<WorldEntity>>>,
    map: TownMap,
    subject: Subject,
    /// Index of the template for something new.
    template: usize,
    form: Form,
    message: Option<(bool, String)>,
    t_regions: Option<Task<Vec<RegionInfo>>>,
    t_realms: Option<Task<Vec<RealmStatus>>>,
    t_list: Option<Task<Sourced<Vec<WorldEntity>>>>,
    t_change: Option<Task<Done>>,
    /// The entity that was dragged last and the tile it came from, until the server has agreed.
    dragged: Option<(i64, (i32, i32))>,
    backups: Backups,
    cluster: Vec<ClusterGroup>,
    cluster_error: Option<String>,
    last_cluster: Option<Instant>,
    t_cluster: Option<Task<Vec<ClusterGroup>>>,
}

/// How often the entities and the cluster status are read again.
const POLL: Duration = Duration::from_secs(3);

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
            map: TownMap::new(ctx),
            subject: Subject::Nothing,
            template: 0,
            form: Form::of_template(&ENTITY_TEMPLATES[0]),
            message: None,
            t_regions: Some(Task::spawn(ctx, move || a.regions())),
            t_realms: None,
            t_list: None,
            t_change: None,
            dragged: None,
            backups: Backups::default(),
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

    /// Shows the entities the server sent. An open form follows its entity, or is closed if that
    /// is gone.
    ///
    /// **Inputs:** `list`. **Output:** none.
    fn take_over(&mut self, list: Sourced<Vec<WorldEntity>>) {
        if let Subject::Existing(id) = self.subject {
            let new = list.data.iter().find(|e| e.entity_id == id);
            match (self.entity(id).map(Form::of_entity), new) {
                (Some(old), Some(new)) => self.form.follow(old, Form::of_entity(new)),
                (_, None) => self.subject = Subject::Nothing,
                (None, Some(_)) => {}
            }
        }
        self.entities = Some(list);
    }

    /// Switches to another region. **Inputs:** `ctx`, `api`, `region` – its index. **Output:** none.
    fn choose_region(&mut self, ctx: &egui::Context, api: &Api, region: usize) {
        self.region = region;
        self.realms.clear();
        self.leave_town();
        self.load_realms(ctx, api);
    }

    /// Forgets everything about the town on the map. Entity numbers are used again in every realm,
    /// so nothing that is still on its way may be taken for the next town.
    ///
    /// **Inputs:** `self`. **Output:** none.
    fn leave_town(&mut self) {
        self.t_list = None;
        self.entities = None;
        self.dragged = None;
        self.subject = Subject::Nothing;
    }

    /// Puts an entity on another tile and asks the server to agree.
    ///
    /// **Inputs:** `ctx`, `api`, `id`, `place`. **Output:** none.
    fn move_entity(&mut self, ctx: &egui::Context, api: &Api, id: i64, place: (i32, i32)) {
        self.dragged = self.put(id, place).map(|from| (id, from));
        let req = EditEntityRequest {
            place: Some(place),
            ..Default::default()
        };
        self.change(ctx, api, id, req);
    }

    /// Moves an entity on the map only.
    ///
    /// **Inputs:** `id`, `place`. **Output:** the tile it was on, if it is there.
    fn put(&mut self, id: i64, place: (i32, i32)) -> Option<(i32, i32)> {
        let all = &mut self.entities.as_mut()?.data;
        let e = all.iter_mut().find(|e| e.entity_id == id)?;
        let from = (e.x, e.y);
        (e.x, e.y) = place;
        Some(from)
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
                Ok(list) => self.take_over(list),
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
        let due = self.last_cluster.is_none_or(|t| t.elapsed() >= POLL);
        if due
            && self.t_cluster.is_none()
            && let Some(region) = self.regions.get(self.region)
        {
            self.last_cluster = Some(Instant::now());
            let (a, game) = (api.clone(), api.game_url(region));
            self.t_cluster = Some(Task::spawn(ctx, move || a.cluster(&game)));
            // What other admins have done.
            if self.t_change.is_none() && self.t_list.is_none() {
                self.load_entities(ctx, api);
            }
        }
        ctx.request_repaint_after(POLL);
        if let Some(r) = take(&mut self.t_change) {
            match r {
                Ok(done) => {
                    self.message = Some((false, done.text));
                    if done.close {
                        self.subject = Subject::Nothing;
                    }
                }
                Err(e) => {
                    self.message = Some((true, e));
                    if let Some((id, from)) = self.dragged {
                        self.put(id, from);
                    }
                }
            }
            self.dragged = None;
            self.load_entities(ctx, api);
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
            // In this row, so that the map never moves when a message appears.
            theme::message(ui, &self.message);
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
            self.choose_region(&ctx, api, region);
        } else if realm != self.realm {
            self.realm = realm;
            self.leave_town();
            self.load_entities(&ctx, api);
        }
        ui.add_space(6.0);

        ui.horizontal_top(|ui| {
            self.map_card(ui, &ctx, api);
            ui.vertical(|ui| {
                theme::card(ui, |ui| {
                    ui.set_width(ui.available_width());
                    self.form_card(ui, &ctx, api);
                });
            });
        });
        ui.add_space(8.0);
        let target = self.target(api);
        self.backups.poll(&ctx, api, target);
        if let Some(realm) = self.realms.get(self.realm) {
            theme::card(ui, |ui| {
                ui.set_width(ui.available_width());
                self.backups.show(ui, api, &realm.name);
            });
            ui.add_space(8.0);
        }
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
                        ui.vertical(|ui| {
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
                    });
                }
            });
        });
    }

    /// The map. A click chooses what the form is about, a drag moves an entity.
    ///
    /// **Inputs:** `ui`, `ctx`, `api`. **Output:** none.
    fn map_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, api: &Api) {
        // As large as possible beside the form and above the database status.
        let (width, height) = (town().width as f32, town().height as f32);
        let room = ctx.content_rect().height() - 240.0;
        let across = (ui.available_width() - FORM_WIDTH) / width;
        let side = across.min(room / height).floor().max(14.0);
        let list = self.entities.iter().flat_map(|l| &l.data);
        let views: Vec<EntityView> = list.map(view).collect();
        let mark = match self.subject {
            Subject::Nothing => Mark::Nothing,
            Subject::New(tile) => Mark::Tile(tile),
            Subject::Existing(id) => Mark::Entity(id),
        };
        match self.map.show(ui, side, &views, mark) {
            Some(MapAction::Pick(id)) => {
                if let Some(e) = self.entity(id) {
                    self.form = Form::of_entity(e);
                    self.subject = Subject::Existing(id);
                }
            }
            Some(MapAction::Tile(tile)) => {
                if !matches!(self.subject, Subject::New(_)) {
                    self.form = Form::of_template(&ENTITY_TEMPLATES[self.template]);
                }
                self.subject = Subject::New(tile);
            }
            Some(MapAction::Move(id, place)) if self.t_change.is_none() => {
                self.move_entity(ctx, api, id, place);
            }
            _ => {}
        }
    }

    /// An entity of the list. **Inputs:** `id`. **Output:** it, if it is there.
    fn entity(&self, id: i64) -> Option<&WorldEntity> {
        let list = self.entities.as_ref()?;
        list.data.iter().find(|e| e.entity_id == id)
    }

    /// Asks the server to change an entity.
    ///
    /// **Inputs:** `ctx`, `api`, `id`, `req`. **Output:** none.
    fn change(&mut self, ctx: &egui::Context, api: &Api, id: i64, req: EditEntityRequest) {
        if let Some((game, realm)) = self.target(api) {
            let a = api.clone();
            self.t_change = Some(Task::spawn(ctx, move || {
                let e = a.edit_entity(&game, &realm, id, &req)?;
                let what = if req.place.is_some() {
                    format!("{} moved to {}, {}", e.data.name, e.data.x, e.data.y)
                } else {
                    format!("{} changed", e.data.name)
                };
                Ok(Done {
                    text: format!("{what} · saved on {}", e.source),
                    close: req.place.is_none(),
                })
            }));
        }
    }

    /// The form beside the map: for something new, for the entity that is chosen, or an
    /// explanation.
    ///
    /// **Inputs:** `ui`, `ctx`, `api`. **Output:** none.
    fn form_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, api: &Api) {
        match self.subject {
            Subject::Nothing => {
                ui.label(theme::section("The town of this realm"));
                ui.label("Click a free tile to place something.");
                ui.label("Click an entity to change or delete it.");
                ui.label("Drag an entity to move it.");
                ui.add_space(6.0);
                if let Some(list) = &self.entities {
                    ui.label(format!("{} entities", list.data.len()));
                    theme::db_badge(ui, &list.source);
                } else {
                    ui.spinner();
                }
            }
            Subject::New(tile) => self.new_form(ui, ctx, api, tile),
            Subject::Existing(id) => {
                if let Some(e) = self.entity(id).cloned() {
                    self.edit_form(ui, ctx, api, &e);
                }
            }
        }
    }

    /// The form for something new.
    ///
    /// **Inputs:** `ui`, `ctx`, `api`; `tile` – where. **Output:** none.
    fn new_form(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, api: &Api, tile: (i32, i32)) {
        ui.label(theme::section("➕ Place something"));
        ui.label(format!("at {}, {}", tile.0, tile.1));
        ui.add_space(6.0);
        let describe = |t: &EntityTemplate| format!("{} ({})", t.name, t.kind);
        let before = self.template;
        egui::ComboBox::from_id_salt("template")
            .width(FORM_WIDTH - 60.0)
            .selected_text(describe(&ENTITY_TEMPLATES[self.template]))
            .show_ui(ui, |ui| {
                for (i, t) in ENTITY_TEMPLATES.iter().enumerate() {
                    ui.selectable_value(&mut self.template, i, describe(t));
                }
            });
        let template = ENTITY_TEMPLATES[self.template];
        if self.template != before {
            self.form = Form::of_template(&template);
        }
        fields(ui, &mut self.form, &template);
        ui.add_space(8.0);
        let free = town().can_build(tile.0, tile.1);
        if !free {
            ui.colored_label(theme::AMBER, "Nothing can stand on this tile.");
        }
        ui.horizontal(|ui| {
            let place = egui::Button::new(RichText::new("Place here").strong());
            let ready = free && self.t_change.is_none();
            if ui.add_enabled(ready, place).clicked()
                && let Some((game, realm)) = self.target(api)
            {
                match self.form.spawn(&template, tile) {
                    Ok(req) => {
                        let a = api.clone();
                        self.t_change = Some(Task::spawn(ctx, move || {
                            let e = a.spawn_entity(&game, &realm, &req)?;
                            Ok(Done {
                                text: format!("{} placed · saved on {}", e.data.name, e.source),
                                close: true,
                            })
                        }));
                    }
                    Err(why) => self.message = Some((true, why)),
                }
            }
            if ui.button("Cancel").clicked() {
                self.subject = Subject::Nothing;
            }
        });
    }

    /// The form of an entity that is there.
    ///
    /// **Inputs:** `ui`, `ctx`, `api`; `e` – the entity. **Output:** none.
    fn edit_form(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, api: &Api, e: &WorldEntity) {
        let Some(template) = entity_template(e.template_id) else {
            return;
        };
        ui.horizontal(|ui| {
            ui.label(theme::section(&e.name));
            ui.label(RichText::new(format!("{} · {}", template.name, e.kind)).color(theme::BADGE));
        });
        ui.label(format!("at {}, {} · drag it to move it", e.x, e.y));
        ui.label(RichText::new(format!("placed by {} · {}", e.spawned_by_name, e.updated)).small());
        fields(ui, &mut self.form, &template);
        ui.add_space(8.0);
        let idle = self.t_change.is_none();
        ui.horizontal(|ui| {
            let changed = self.form != Form::of_entity(e);
            let save = egui::Button::new(RichText::new("Save").strong());
            if ui.add_enabled(idle && changed, save).clicked() {
                match self.form.edit(e) {
                    Ok(Some(req)) => self.change(ctx, api, e.entity_id, req),
                    Ok(None) => {}
                    Err(why) => self.message = Some((true, why)),
                }
            }
            if ui.button("Close").clicked() {
                self.subject = Subject::Nothing;
            }
            let delete = egui::Button::new(RichText::new("🗑 Delete").color(theme::RED));
            if ui.add_enabled(idle, delete).clicked()
                && let Some((game, realm)) = self.target(api)
            {
                let (a, id, name) = (api.clone(), e.entity_id, e.name.clone());
                self.t_change = Some(Task::spawn(ctx, move || {
                    a.delete_entity(&game, &realm, id)?;
                    Ok(Done {
                        text: format!("{name} deleted"),
                        close: true,
                    })
                }));
            }
        });
        ui.add_space(6.0);
        ui.label(
            RichText::new("Changes are for all players of the realm, and are logged.").small(),
        );
    }
}

/// Space for the form beside the map.
const FORM_WIDTH: f32 = 400.0;

/// The fields that fit a kind of entity: a name for all, a role for NPCs, a level for monsters.
///
/// **Inputs:** `ui`; `form`; `template` – of the entity. **Output:** none.
fn fields(ui: &mut egui::Ui, form: &mut Form, template: &EntityTemplate) {
    // The outline shows what can be typed into.
    ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::new(1.0, egui::Color32::GRAY);
    ui.add_space(8.0);
    egui::Grid::new("entity form")
        .num_columns(2)
        .spacing([16.0, 8.0])
        .show(ui, |ui| {
            ui.label("Name");
            ui.add(
                egui::TextEdit::singleline(&mut form.name)
                    .hint_text(template.name)
                    .char_limit(20)
                    .desired_width(200.0),
            );
            ui.end_row();
            match template.kind {
                "npc" => {
                    ui.label("Role");
                    let role = npc_role(&form.npc_role).map_or("?", |r| r.name);
                    egui::ComboBox::from_id_salt("role")
                        .selected_text(role)
                        .show_ui(ui, |ui| {
                            for r in NPC_ROLES {
                                ui.selectable_value(&mut form.npc_role, r.id.to_string(), r.name);
                            }
                        });
                    ui.end_row();
                }
                "monster" => {
                    ui.label("Level");
                    ui.add(
                        egui::TextEdit::singleline(&mut form.level)
                            .char_limit(2)
                            .desired_width(40.0),
                    );
                    ui.end_row();
                }
                _ => {}
            }
        });
    if let Some(role) = npc_role(&form.npc_role) {
        ui.label(RichText::new(format!("Says: \"{}\"", role.lines[0])).small());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_test::{Texts, click, frame, has};

    /// An entity of a template. **Inputs:** `entity_id`, `template_id`, `name`. **Output:** it, on
    /// tile 10, 12.
    fn entity(entity_id: i64, template_id: i32, name: &str) -> WorldEntity {
        let t = entity_template(template_id).unwrap();
        WorldEntity {
            entity_id,
            template_id,
            name: name.into(),
            kind: t.kind.into(),
            x: 10,
            y: 12,
            level: t.base_level,
            npc_role: t.npc_role.map(Into::into),
            spawned_by: None,
            spawned_by_name: "system".into(),
            updated: "2026-12-27 12:00:00".into(),
        }
    }

    /// An editor with entities, opened on one of them.
    ///
    /// **Inputs:** `ctx`, `entities`; `id` – which one. **Output:** the screen.
    fn editing(ctx: &egui::Context, entities: Vec<WorldEntity>, id: i64) -> AdminScreen {
        let mut s = AdminScreen::new(ctx, &Api::new("http://localhost:1"));
        s.form = Form::of_entity(entities.iter().find(|e| e.entity_id == id).unwrap());
        s.subject = Subject::Existing(id);
        s.entities = Some(Sourced {
            source: "silverpine-primary".into(),
            data: entities,
        });
        s
    }

    /// Draws the form. **Inputs:** `ctx`, `s`. **Output:** the texts.
    fn form(ctx: &egui::Context, s: &mut AdminScreen) -> Texts {
        let api = Api::new("http://localhost:1");
        frame(ctx, &mut |ui| s.form_card(ui, ctx, &api), vec![])
    }

    /// The form shows only what fits: a role for people, a level for monsters, neither for things.
    #[test]
    fn the_form_fits_the_entity() {
        let ctx = egui::Context::default();
        let all = [
            entity(1, 14, "Old Hobb"),
            entity(2, 1, "Fang"),
            entity(3, 11, "Sealed Chest"),
        ];
        for (id, role, level) in [(1, true, false), (2, false, true), (3, false, false)] {
            let mut s = editing(&ctx, all.to_vec(), id);
            let texts = form(&ctx, &mut s);
            assert!(has(&texts, "Name"));
            assert_eq!(has(&texts, "Role"), role, "{id}");
            assert_eq!(has(&texts, "Level"), level, "{id}");
        }
    }

    /// Choosing another role and saving sends just that; an unchanged form has nothing to save.
    #[test]
    fn only_changes_are_sent() {
        let ctx = egui::Context::default();
        let api = Api::new("http://localhost:1");
        let hobb = entity(1, 14, "Old Hobb");
        let mut s = editing(&ctx, vec![hobb.clone()], 1);
        assert_eq!(s.form.edit(&hobb), Ok(None));
        let mut draw = |ui: &mut egui::Ui| s.form_card(ui, &ctx, &api);
        click(&ctx, &mut draw, "Soldier");
        click(&ctx, &mut draw, "Towner");
        let sent = s.form.edit(&hobb).unwrap().unwrap();
        let role = Some("towner".to_string());
        let expected = EditEntityRequest {
            npc_role: role,
            ..Default::default()
        };
        assert_eq!(sent, expected);

        s.form.name = String::new();
        s.form.level = "1".into();
        let sent = s.form.edit(&hobb).unwrap().unwrap();
        assert_eq!(sent.name.as_deref(), Some(""), "the template's name again");
        s.form.level = "many".into();
        assert!(s.form.edit(&hobb).is_err());
    }

    /// Something new takes over what is entered, and the template's name if there is none.
    #[test]
    fn new_entities_take_the_form() {
        let soldier = entity_template(14).unwrap();
        let mut f = Form::of_template(&soldier);
        let req = f.spawn(&soldier, (3, 4)).unwrap();
        assert_eq!((req.template_id, req.x, req.y), (14, 3, 4));
        assert_eq!((req.name, req.npc_role), (None, Some("soldier".into())));
        (f.name, f.npc_role) = (" Runa ".into(), "greeter".into());
        let req = f.spawn(&soldier, (3, 4)).unwrap();
        assert_eq!(req.name.as_deref(), Some("Runa"));
        assert_eq!(req.npc_role.as_deref(), Some("greeter"));
        let wolf = entity_template(1).unwrap();
        let req = Form::of_template(&wolf).spawn(&wolf, (3, 4)).unwrap();
        assert_eq!((req.level, req.npc_role), (Some(5), None));
    }

    /// When another admin has deleted the chosen entity, its form closes.
    #[test]
    fn the_form_closes_when_its_entity_is_gone() {
        let ctx = egui::Context::default();
        let mut s = editing(&ctx, vec![entity(1, 14, "Old Hobb")], 1);
        let list = |data| Sourced {
            source: "silverpine-primary".to_string(),
            data,
        };
        s.take_over(list(vec![entity(1, 14, "Runa")]));
        assert_eq!(s.subject, Subject::Existing(1));
        s.take_over(list(vec![entity(2, 1, "Fang")]));
        assert_eq!(s.subject, Subject::Nothing);
    }

    /// A list from the server. **Inputs:** `data`. **Output:** the list.
    fn list(data: Vec<WorldEntity>) -> Sourced<Vec<WorldEntity>> {
        Sourced {
            source: "silverpine-primary".into(),
            data,
        }
    }

    /// Another admin renames an NPC while its form is open: the form shows the new name, and
    /// saving another field doesn't bring the old one back. What was typed here stays.
    #[test]
    fn changes_by_others_are_not_undone() {
        let ctx = egui::Context::default();
        let mut s = editing(&ctx, vec![entity(1, 14, "Old Hobb")], 1);
        s.form.npc_role = "towner".into();
        s.take_over(list(vec![entity(1, 14, "Runa")]));
        assert_eq!(s.form.name, "Runa");
        let sent = s.form.edit(s.entity(1).unwrap()).unwrap().unwrap();
        let expected = EditEntityRequest {
            npc_role: Some("towner".into()),
            ..Default::default()
        };
        assert_eq!(sent, expected);

        s.form.name = "Mine".into();
        s.take_over(list(vec![entity(1, 14, "Theirs")]));
        assert_eq!(s.form.name, "Mine");
    }

    /// Waits for the answer to a change. **Inputs:** `ctx`, `s`; `answer`. **Output:** none.
    fn answer(ctx: &egui::Context, s: &mut AdminScreen, answer: Result<Done, String>) {
        let api = Api::new("http://localhost:1");
        s.t_change = Some(Task::spawn(ctx, move || answer));
        while s.t_change.is_some() {
            s.poll(ctx, &api);
        }
    }

    /// Dragging an entity leaves its form open with what was typed; saving or deleting closes it.
    #[test]
    fn a_drag_keeps_the_form() {
        let ctx = egui::Context::default();
        for (close, subject) in [(false, Subject::Existing(1)), (true, Subject::Nothing)] {
            let mut s = editing(&ctx, vec![entity(1, 14, "Old Hobb")], 1);
            s.form.name = "Runa".into();
            let done = Done {
                text: "done".into(),
                close,
            };
            answer(&ctx, &mut s, Ok(done));
            assert_eq!(s.subject, subject);
            assert_eq!(s.form.name, "Runa");
        }
    }

    /// A refused drag puts the entity back and says why.
    #[test]
    fn a_refused_drag_is_put_back() {
        let ctx = egui::Context::default();
        let api = Api::new("http://localhost:1");
        let mut s = editing(&ctx, vec![entity(1, 14, "Old Hobb")], 1);
        s.move_entity(&ctx, &api, 1, (20, 16));
        assert_eq!((s.entity(1).unwrap().x, s.entity(1).unwrap().y), (20, 16));
        let why = "400 – nothing can be placed at 20, 16";
        answer(&ctx, &mut s, Err(why.into()));
        assert_eq!((s.entity(1).unwrap().x, s.entity(1).unwrap().y), (10, 12));
        assert_eq!(s.message, Some((true, why.to_string())));
    }

    /// Entities of the region that was left don't appear in the new one, however late they come.
    #[test]
    fn a_late_list_of_another_region_is_ignored() {
        let ctx = egui::Context::default();
        let api = Api::new("http://localhost:1");
        let mut s = AdminScreen::new(&ctx, &api);
        let region = |id: &str| RegionInfo {
            id: id.into(),
            name: id.to_uppercase(),
            game_server_port: 1,
            game_server_host: None,
            realms: vec![],
        };
        s.t_regions = None;
        s.regions = vec![region("eu"), region("na")];
        s.t_list = Some(Task::spawn(&ctx, || Ok(list(vec![]))));
        s.choose_region(&ctx, &api, 1);
        std::thread::sleep(Duration::from_millis(100));
        s.poll(&ctx, &api);
        assert!(s.entities.is_none());
    }
}
