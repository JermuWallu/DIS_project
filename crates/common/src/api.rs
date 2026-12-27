//! Request and response bodies shared by the services and the egui client (JSON over HTTP).

use serde::{Deserialize, Serialize};

use crate::auth::Role;

/// `POST /register` body.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterRequest {
    pub email: String,
    pub nickname: String,
    pub password: String,
}

/// `POST /login` body.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

/// Public account data (the profile fragment of Account).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AccountInfo {
    pub account_id: i64,
    pub nickname: String,
    pub role: Role,
    /// `active`, `muted` or `banned`.
    pub status: String,
}

/// `POST /login` response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginResponse {
    pub token: String,
    pub account: AccountInfo,
}

/// A realm as the client sees it (no database details).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RealmInfo {
    pub id: String,
    pub name: String,
    pub kind: String,
}

/// A region as the client sees it: where its game server listens and which realms it has.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegionInfo {
    pub id: String,
    pub name: String,
    pub game_server_port: u16,
    /// Host of the region's game server when it runs on its own machine; `None` means the
    /// account service's host.
    #[serde(default)]
    pub game_server_host: Option<String>,
    pub realms: Vec<RealmInfo>,
}

impl RegionInfo {
    /// The base URL of the region's game server: the region's own host if it has one, otherwise
    /// the account service's host; always the region's port.
    ///
    /// **Inputs:** `account_url` – e.g. `http://192.168.1.50:8080`.
    /// **Output:** e.g. `http://192.168.1.50:8081`.
    pub fn game_url(&self, account_url: &str) -> String {
        let host = account_url.rsplit_once(':').map_or(account_url, |(h, _)| h);
        match &self.game_server_host {
            // Keep the scheme of the account URL, swap in the region's own host.
            Some(h) => {
                let scheme = host.split_once("://").map_or("http", |(s, _)| s);
                format!("{scheme}://{h}:{}", self.game_server_port)
            }
            None => format!("{host}:{}", self.game_server_port),
        }
    }
}

/// Every error response: `{"error": "..."}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
}

/// Any game-server response together with the database node it was read from, so the client
/// can label every panel with its source (as the Part 1 mock-ups do).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sourced<T> {
    /// Node name, e.g. `silverpine-primary` or `global-replica-eu`.
    pub source: String,
    pub data: T,
}

/// A realm in the realm list of the region/realm screen (Fig 2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RealmStatus {
    pub id: String,
    pub name: String,
    pub kind: String,
    /// `online`, `failover` (running on its promoted standby), `restoring` (closed until a backup is
    /// restored) or `down`.
    pub status: String,
    /// Number of characters on the realm.
    pub population: i64,
    /// The caller's characters on the realm.
    pub your_characters: i64,
    /// Node currently serving as the realm's primary.
    pub primary_node: String,
}

/// One skill of a character.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillLevel {
    pub skill_id: i16,
    pub name: String,
    pub level: i16,
    pub xp: i64,
}

/// A character with its skills.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CharacterInfo {
    pub character_id: i64,
    pub realm_id: String,
    pub name: String,
    pub gold: i64,
    pub total_xp: i64,
    pub total_level: i64,
    pub guild: Option<String>,
    pub skills: Vec<SkillLevel>,
}

/// `POST /realms/{realm}/characters` body.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateCharacterRequest {
    pub name: String,
}

/// A friend in the friends panel (Fig 2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FriendInfo {
    pub account_id: i64,
    pub nickname: String,
    pub status: String,
    /// Realms of this region where the friend has characters (read from each realm DB).
    pub realms: Vec<String>,
    /// Signed in now, in any region.
    pub online: bool,
    /// The town the friend is in, if any.
    pub place: Option<FriendPlace>,
}

/// Where a friend is playing now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FriendPlace {
    /// Name of the realm.
    pub realm: String,
    /// Name of the friend's character there.
    pub character: String,
}

/// What a member may do in a guild; a higher rank may do everything a lower one may.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuildRank {
    Member,
    /// Guards the gate: invites people, and sends normal members away.
    Warden,
    /// Founded the guild, or took it over. There is exactly one.
    Leader,
}

impl GuildRank {
    /// The name in the database. **Inputs:** `self`. **Output:** e.g. `warden`.
    pub fn as_str(self) -> &'static str {
        match self {
            GuildRank::Member => "member",
            GuildRank::Warden => "warden",
            GuildRank::Leader => "leader",
        }
    }

    /// Reads a rank from the database. **Inputs:** `text`. **Output:** the rank, if there is one.
    pub fn parse(text: &str) -> Option<GuildRank> {
        [GuildRank::Member, GuildRank::Warden, GuildRank::Leader]
            .into_iter()
            .find(|r| r.as_str() == text)
    }

    /// Whether this rank may invite characters. **Inputs:** `self`. **Output:** `true` if so.
    pub fn may_invite(self) -> bool {
        self >= GuildRank::Warden
    }

    /// Whether this rank may send a member away: Wardens only normal members, the leader everybody
    /// else. **Inputs:** `member` – their rank. **Output:** `true` if so.
    pub fn may_remove(self, member: GuildRank) -> bool {
        self >= GuildRank::Warden && self > member
    }

    /// Whether this rank may change the ranks of others, hand the guild over and disband it.
    ///
    /// **Inputs:** `self`. **Output:** `true` if so.
    pub fn may_lead(self) -> bool {
        self == GuildRank::Leader
    }
}

/// A member of a guild as the others see it. Whether they are in the town isn't in here: the client
/// hears of everybody who comes and goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuildMember {
    pub character_id: i64,
    pub name: String,
    pub rank: GuildRank,
}

/// A character's guild.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuildInfo {
    pub name: String,
    /// The character's own rank.
    pub rank: GuildRank,
    /// Everybody, highest rank first.
    pub members: Vec<GuildMember>,
}

/// `POST /realms/{realm}/guild` body.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FoundGuildRequest {
    /// The caller's character, who becomes the leader.
    pub character_id: i64,
    pub name: String,
}

/// `PUT /realms/{realm}/guild/members/{member}` body.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetRankRequest {
    /// The caller's character, who must be the leader.
    pub character_id: i64,
    /// The member's new rank. `leader` hands the guild over; the old leader becomes a Warden.
    pub rank: GuildRank,
}

/// One row of the global leaderboard.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LeaderboardRow {
    pub rank: i64,
    pub account_id: i64,
    pub nickname: String,
    pub total_xp: i64,
    /// Region where the account has most XP.
    pub region: String,
}

/// The global leaderboard: the top rows and the caller's own row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Leaderboard {
    pub top: Vec<LeaderboardRow>,
    pub me: Option<LeaderboardRow>,
}

/// What players may know about somebody else's character: "limited info" (Part 1 §2.1), so no
/// gold, no skills and no account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicCharacter {
    pub character_id: i64,
    pub name: String,
    pub guild: Option<String>,
    pub total_level: i64,
}

/// Result of a committed trade.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TradeResult {
    pub from_character_id: i64,
    pub to_character_id: i64,
    pub amount: i64,
    pub from_gold: i64,
    pub to_gold: i64,
    /// How many attempts it took (> 1 after a deadlock or lock timeout was retried).
    pub attempts: u32,
}

/// One realm chat message (SPEC Assumption 8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub message_id: i64,
    pub character_id: i64,
    pub character_name: String,
    pub body: String,
    /// Time sent, `HH:MM:SS` UTC.
    pub time: String,
}

/// An account as staff see it (Fig 3 "Account" card). The email is always masked.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModAccount {
    pub account_id: i64,
    pub nickname: String,
    pub email_masked: String,
    pub role: String,
    pub status: String,
    pub warning_count: i32,
    /// `YYYY-MM-DD`.
    pub created: String,
    /// Last kick, `YYYY-MM-DD HH:MM:SS` UTC.
    pub kicked_at: Option<String>,
    pub friends: i64,
}

/// The account behind a character. Staff see it in the town, players don't.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterOwner {
    pub account_id: i64,
    pub nickname: String,
}

/// A character found by its name, with the account behind it (moderator view).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterMatch {
    pub character_id: i64,
    pub name: String,
    pub realm_id: String,
    pub realm_name: String,
    pub account_id: i64,
    pub nickname: String,
}

/// Answer to `GET /mod/characters?name=`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CharacterSearch {
    /// Best match first.
    pub matches: Vec<CharacterMatch>,
    /// Names of the realms whose replica could not be read.
    pub unavailable: Vec<String>,
}

/// Body of a staff action (`POST /mod/accounts/{id}/{action}`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StaffActionRequest {
    /// Free text stored in the audit log.
    #[serde(default)]
    pub reason: Option<String>,
}

/// One activity-log row (moderator view).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityRow {
    /// `YYYY-MM-DD HH:MM:SS` UTC.
    pub time: String,
    pub character_name: String,
    pub kind: String,
    pub detail: String,
}

/// What a moderator sees of one account on one realm, read from the realm's async replica.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RealmModView {
    pub realm_id: String,
    pub realm_name: String,
    /// Node the data came from (the realm replica).
    pub source: String,
    /// Set if the replica could not be read; the lists are then empty.
    pub error: Option<String>,
    pub characters: Vec<CharacterInfo>,
    pub activity: Vec<ActivityRow>,
    pub chat: Vec<ChatMessage>,
}

/// `PUT /admin/accounts/{id}/role` body. Only `player` and `moderator` can be granted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleChangeRequest {
    pub role: String,
}

/// Result of an account deletion (two-phase commit over the global DB and every realm).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteAccountResult {
    pub account_id: i64,
    /// The prepared-transaction id used on every participant.
    pub transaction: String,
    /// Database nodes that took part (global primary first).
    pub participants: Vec<String>,
    pub characters_deleted: i64,
    /// Participants whose `COMMIT PREPARED` failed after the decision; recovery finishes them.
    pub pending: Vec<String>,
}

/// Why a backup was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupKind {
    /// By the server, once a day. Only the newest few are kept.
    Daily,
    /// By an admin. It stays until an admin deletes it.
    Manual,
}

/// A backup of a database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupInfo {
    pub id: String,
    /// Name of the database, e.g. `silverpine`.
    pub database: String,
    /// When it was made, in seconds since 1970.
    pub taken: i64,
    pub kind: BackupKind,
    /// Nickname of the admin who made it.
    pub by: Option<String>,
    /// Node the data was read from.
    pub source: String,
    /// Characters in it (accounts, for the global database).
    pub count: i64,
    /// Size of the file in bytes.
    pub size: u64,
}

/// `GET /admin/realms/{realm}/backups` response.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupList {
    /// Newest first.
    pub backups: Vec<BackupInfo>,
    /// What is being done to the realm right now, e.g. `backing up`.
    pub doing: Option<String>,
    /// Why the last attempt failed; empty again after the next success.
    pub error: Option<String>,
}

/// A world entity on a realm (Fig 4 "Active world entities"), as admins see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldEntity {
    pub entity_id: i64,
    pub template_id: i32,
    /// Its own name, or else the template's, e.g. "Ashen Drake".
    pub name: String,
    /// `monster`, `npc`, `resource` or `object`.
    pub kind: String,
    /// Tile of the town it stands on.
    pub x: i32,
    pub y: i32,
    pub level: i32,
    /// What it says when talked to (see `static_data::NPC_ROLES`); only NPCs have a role.
    pub npc_role: Option<String>,
    pub spawned_by: Option<i64>,
    /// Nickname of the admin who spawned it, or `system`.
    pub spawned_by_name: String,
    /// Last change, `YYYY-MM-DD HH:MM:SS` UTC.
    pub updated: String,
}

/// `POST /admin/realms/{realm}/entities` body. What is left out comes from the template.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpawnEntityRequest {
    pub template_id: i32,
    pub x: i32,
    pub y: i32,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub level: Option<i32>,
    #[serde(default)]
    pub npc_role: Option<String>,
}

/// `PATCH /admin/realms/{realm}/entities/{id}` body: fields to change.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditEntityRequest {
    /// The tile to move to, as `(x, y)`.
    #[serde(default)]
    pub place: Option<(i32, i32)>,
    /// A new name; empty for the template's.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub level: Option<i32>,
    #[serde(default)]
    pub npc_role: Option<String>,
}

/// Health and replication state of one database node (Fig 4 "Database cluster status").
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeStatus {
    pub service: String,
    /// `primary`, `standby`, `replica`, `subscriber`, `failed primary` (the configured primary,
    /// down), or `stale primary` (an old primary running again after a failover).
    pub role: String,
    pub up: bool,
    /// From the current primary's `pg_stat_replication`: `sync`, `async`, … (followers only).
    pub sync_state: Option<String>,
    /// Replay lag in milliseconds (followers only).
    pub lag_ms: Option<i64>,
    /// WAL bytes not yet replayed (followers only).
    pub lag_bytes: Option<i64>,
}

/// One replicated group: the global DB or one realm.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterGroup {
    /// `global` or a realm id.
    pub name: String,
    /// `healthy`, `failover` (running on the promoted standby) or `down`.
    pub status: String,
    pub nodes: Vec<NodeStatus>,
}

/// What a node's state means for the realm; the crystals in the town show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeHealth {
    /// The primary, or a follower that receives everything the primary writes.
    Healthy,
    /// The former standby, now the primary.
    Promoted,
    /// A follower that is fine, but there is no primary to follow at the moment.
    Waiting,
    Down,
    /// Running, but not following the current primary: its data is getting old.
    OutOfDate,
}

impl ClusterGroup {
    /// Works out what the state of one of the group's nodes means.
    ///
    /// **Inputs:** `node` – one of `self.nodes`. **Output:** its health.
    pub fn health(&self, node: &NodeStatus) -> NodeHealth {
        if !node.up {
            NodeHealth::Down
        } else if node.role == "primary" {
            if self.status == "failover" {
                NodeHealth::Promoted
            } else {
                NodeHealth::Healthy
            }
        } else if self.status == "down" {
            NodeHealth::Waiting
        } else if node.sync_state.is_some() {
            NodeHealth::Healthy
        } else {
            NodeHealth::OutOfDate
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table of guild rights: what each rank may do, also to whom. Nobody sends the leader away.
    #[test]
    fn guild_rights() {
        use GuildRank::{Leader, Member, Warden};
        for (rank, invite, removes, lead) in [
            (Member, false, &[][..], false),
            (Warden, true, &[Member][..], false),
            (Leader, true, &[Member, Warden][..], true),
        ] {
            assert_eq!(rank.may_invite(), invite, "{rank:?}");
            assert_eq!(rank.may_lead(), lead, "{rank:?}");
            for other in [Member, Warden, Leader] {
                let may = removes.contains(&other);
                assert_eq!(rank.may_remove(other), may, "{rank:?} removes {other:?}");
            }
            assert_eq!(GuildRank::parse(rank.as_str()), Some(rank));
        }
        assert_eq!(GuildRank::parse("officer"), None);
    }

    /// A realm's health from `(role, up, sync_state)` per node. **Inputs:** `status`, `nodes`.
    /// **Output:** the health of each node.
    fn health(status: &str, nodes: [(&str, bool, Option<&str>); 3]) -> Vec<NodeHealth> {
        let group = ClusterGroup {
            name: "silverpine".into(),
            status: status.into(),
            nodes: nodes
                .map(|(role, up, sync)| NodeStatus {
                    service: "x".into(),
                    role: role.into(),
                    up,
                    sync_state: sync.map(Into::into),
                    lag_ms: None,
                    lag_bytes: None,
                })
                .into(),
        };
        group.nodes.iter().map(|n| group.health(n)).collect()
    }

    /// The states of a realm's nodes through a failover and back.
    #[test]
    fn health_follows_a_failover() {
        use NodeHealth::*;
        let (sync, repl) = (Some("sync"), Some("async"));
        assert_eq!(
            health(
                "healthy",
                [
                    ("primary", true, None),
                    ("standby", true, sync),
                    ("replica", true, repl)
                ]
            ),
            [Healthy, Healthy, Healthy]
        );
        assert_eq!(
            health(
                "healthy",
                [
                    ("primary", true, None),
                    ("standby", false, None),
                    ("replica", true, repl)
                ]
            ),
            [Healthy, Down, Healthy],
            "only the standby is stopped"
        );
        assert_eq!(
            health(
                "down",
                [
                    ("primary", false, None),
                    ("standby", true, None),
                    ("replica", true, None)
                ]
            ),
            [Down, Waiting, Waiting],
            "killed, and nothing promoted yet"
        );
        assert_eq!(
            health(
                "failover",
                [
                    ("failed primary", false, None),
                    ("primary", true, None),
                    ("replica", true, None)
                ]
            ),
            [Down, Promoted, OutOfDate]
        );
        assert_eq!(
            health(
                "failover",
                [
                    ("stale primary", true, None),
                    ("primary", true, None),
                    ("replica", true, None)
                ]
            ),
            [OutOfDate, Promoted, OutOfDate],
            "the old primary was started again"
        );
    }
}
