//! Blocking HTTP client for the WOAH services. The UI calls these from worker threads
//! (see `crate::task`), never from the UI thread.

use common::api::{
    AccountInfo, BackupInfo, BackupList, CharacterInfo, CharacterSearch, ChatMessage, ClusterGroup,
    CreateCharacterRequest, DeleteAccountResult, EditEntityRequest, ErrorBody, FoundGuildRequest,
    FriendInfo, GuildInfo, Leaderboard, LoginRequest, LoginResponse, ModAccount, RealmModView,
    RealmStatus, RegionInfo, RegisterRequest, RoleChangeRequest, SetRankRequest, Sourced,
    SpawnEntityRequest, StaffActionRequest, WorldEntity,
};
use reqwest::blocking::{Client, RequestBuilder};
use serde::de::DeserializeOwned;

/// Connection to the account service plus the session token after login.
#[derive(Clone)]
pub struct Api {
    http: Client,
    account_url: String,
    token: Option<String>,
    /// Percentage of UDP packets to throw away in the town, to show that it does no harm.
    pub udp_loss: u8,
}

impl Api {
    /// Creates a client for an account service.
    ///
    /// **Inputs:** `account_url` – e.g. `http://192.168.1.50:8080`. **Output:** the client.
    pub fn new(account_url: &str) -> Api {
        let http = Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .expect("HTTP client");
        Api {
            http,
            account_url: account_url.trim_end_matches('/').to_string(),
            token: None,
            udp_loss: 0,
        }
    }

    /// The session token, if logged in. **Inputs:** `self`. **Output:** the token.
    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// Forgets the session token (log out). **Inputs:** `self`. **Output:** none.
    pub fn logout(&mut self) {
        self.token = None;
    }

    /// The base URL of a region's game server, see [`RegionInfo::game_url`].
    ///
    /// **Inputs:** `region`. **Output:** e.g. `http://192.168.1.50:8081`.
    pub fn game_url(&self, region: &RegionInfo) -> String {
        region.game_url(&self.account_url)
    }

    /// Adds the bearer token (if any) and sends a request, decoding JSON or the error body.
    ///
    /// **Inputs:** `req` – a prepared request. **Output:** the decoded body.
    /// **Errors:** the server's `{"error"}` message prefixed with the status, or a network error.
    pub fn send<T: DeserializeOwned>(&self, req: RequestBuilder) -> Result<T, String> {
        let req = match &self.token {
            Some(t) => req.bearer_auth(t),
            None => req,
        };
        let resp = req
            .send()
            .map_err(|e| format!("cannot reach server: {e}"))?;
        let status = resp.status();
        if status == reqwest::StatusCode::NO_CONTENT {
            // No body (e.g. a deletion): decode `null`, which fits `()`.
            serde_json::from_str("null").map_err(|e| format!("bad response: {e}"))
        } else if status.is_success() {
            resp.json::<T>().map_err(|e| format!("bad response: {e}"))
        } else {
            let msg = resp
                .json::<ErrorBody>()
                .map(|b| b.error)
                .unwrap_or_else(|_| "no details".into());
            Err(format!("{} – {msg}", status.as_u16()))
        }
    }

    /// GETs a JSON resource from any WOAH service.
    ///
    /// **Inputs:** `url` – absolute URL. **Output:** decoded body. **Errors:** see [`Api::send`].
    pub fn get<T: DeserializeOwned>(&self, url: &str) -> Result<T, String> {
        self.send(self.http.get(url))
    }

    /// POSTs JSON to any WOAH service.
    ///
    /// **Inputs:** `url`; `body` – serialisable request. **Output:** decoded response.
    /// **Errors:** see [`Api::send`].
    pub fn post<B: serde::Serialize, T: DeserializeOwned>(
        &self,
        url: &str,
        body: &B,
    ) -> Result<T, String> {
        self.send(self.http.post(url).json(body))
    }

    /// PATCHes JSON to any WOAH service. **Inputs/Output/Errors:** as [`Api::post`].
    pub fn patch<B: serde::Serialize, T: DeserializeOwned>(
        &self,
        url: &str,
        body: &B,
    ) -> Result<T, String> {
        self.send(self.http.patch(url).json(body))
    }

    /// DELETEs a resource. **Inputs:** `url`. **Output:** decoded response. **Errors:** see [`Api::send`].
    pub fn delete<T: DeserializeOwned>(&self, url: &str) -> Result<T, String> {
        self.send(self.http.delete(url))
    }

    /// Creates an account (`POST /register`).
    ///
    /// **Inputs:** `email`, `nickname`, `password`. **Output:** the new account.
    /// **Errors:** e.g. `409 – nickname is taken`, `400 – …`.
    pub fn register(
        &self,
        email: &str,
        nickname: &str,
        password: &str,
    ) -> Result<AccountInfo, String> {
        let body = RegisterRequest {
            email: email.into(),
            nickname: nickname.into(),
            password: password.into(),
        };
        self.post(&format!("{}/register", self.account_url), &body)
    }

    /// Logs in (`POST /login`) and keeps the token for later requests.
    ///
    /// **Inputs:** `email`, `password`. **Output:** the account. **Errors:** 401 / 403 messages.
    pub fn login(&mut self, email: &str, password: &str) -> Result<AccountInfo, String> {
        let body = LoginRequest {
            email: email.into(),
            password: password.into(),
        };
        let r: LoginResponse = self.post(&format!("{}/login", self.account_url), &body)?;
        self.token = Some(r.token);
        Ok(r.account)
    }

    /// Lists regions and realms (`GET /regions`).
    ///
    /// **Inputs:** none. **Output:** the regions. **Errors:** see [`Api::send`].
    pub fn regions(&self) -> Result<Vec<RegionInfo>, String> {
        self.get(&format!("{}/regions", self.account_url))
    }

    /// The account service URL. **Inputs:** `self`. **Output:** the URL.
    pub fn account_url(&self) -> &str {
        &self.account_url
    }

    /// Realms of a region with status (`GET /realms` on its game server).
    ///
    /// **Inputs:** `game` – game-server base URL. **Output:** the realms. **Errors:** see [`Api::send`].
    pub fn realms(&self, game: &str) -> Result<Vec<RealmStatus>, String> {
        self.get(&format!("{game}/realms"))
    }

    /// The caller's characters on a realm.
    ///
    /// **Inputs:** `game`, `realm`. **Output:** characters with source node. **Errors:** see [`Api::send`].
    pub fn characters(
        &self,
        game: &str,
        realm: &str,
    ) -> Result<Sourced<Vec<CharacterInfo>>, String> {
        self.get(&format!("{game}/realms/{realm}/characters"))
    }

    /// Creates a character on a realm.
    ///
    /// **Inputs:** `game`, `realm`, `name`. **Output:** the new character. **Errors:** 400/409 messages.
    pub fn create_character(
        &self,
        game: &str,
        realm: &str,
        name: &str,
    ) -> Result<Sourced<CharacterInfo>, String> {
        self.post(
            &format!("{game}/realms/{realm}/characters"),
            &CreateCharacterRequest { name: name.into() },
        )
    }

    /// The caller's friends (regional replica of the global DB).
    ///
    /// **Inputs:** `game`. **Output:** friends with source node. **Errors:** see [`Api::send`].
    pub fn friends(&self, game: &str) -> Result<Sourced<Vec<FriendInfo>>, String> {
        self.get(&format!("{game}/friends"))
    }

    /// The guild of one of the caller's characters (realm primary).
    ///
    /// **Inputs:** `game`, `realm`, `character`. **Output:** the guild, `None` without one, with the
    /// source node. **Errors:** see [`Api::send`].
    pub fn guild(
        &self,
        game: &str,
        realm: &str,
        character: i64,
    ) -> Result<Sourced<Option<GuildInfo>>, String> {
        self.get(&format!(
            "{game}/realms/{realm}/guild?character={character}"
        ))
    }

    /// Founds a guild with a character as its leader.
    ///
    /// **Inputs:** `game`, `realm`; `req` – character and name. **Output:** none.
    /// **Errors:** e.g. `409 – … is already taken`, see [`Api::send`].
    pub fn found_guild(
        &self,
        game: &str,
        realm: &str,
        req: &FoundGuildRequest,
    ) -> Result<(), String> {
        self.post(&format!("{game}/realms/{realm}/guild"), req)
    }

    /// Changes a member's rank, or hands the guild over (rank `leader`).
    ///
    /// **Inputs:** `game`, `realm`; `member` – character; `req` – who acts, and the rank.
    /// **Output:** none. **Errors:** see [`Api::send`].
    pub fn set_guild_rank(
        &self,
        game: &str,
        realm: &str,
        member: i64,
        req: &SetRankRequest,
    ) -> Result<(), String> {
        let url = format!("{game}/realms/{realm}/guild/members/{member}");
        self.send(self.http.put(url).json(req))
    }

    /// Sends a member away from the guild, or leaves it.
    ///
    /// **Inputs:** `game`, `realm`; `by` – the own character; `member` – who goes.
    /// **Output:** none. **Errors:** see [`Api::send`].
    pub fn leave_guild(&self, game: &str, realm: &str, by: i64, member: i64) -> Result<(), String> {
        let path = format!("guild/members/{member}?character={by}");
        self.delete(&format!("{game}/realms/{realm}/{path}"))
    }

    /// Disbands the guild that a character leads.
    ///
    /// **Inputs:** `game`, `realm`, `character`. **Output:** none. **Errors:** see [`Api::send`].
    pub fn disband_guild(&self, game: &str, realm: &str, character: i64) -> Result<(), String> {
        self.delete(&format!(
            "{game}/realms/{realm}/guild?character={character}"
        ))
    }

    /// Ends a friendship, for both.
    ///
    /// **Inputs:** `game`; `friend` – account id. **Output:** none. **Errors:** see [`Api::send`].
    pub fn unfriend(&self, game: &str, friend: i64) -> Result<(), String> {
        self.delete(&format!("{game}/friends/{friend}"))
    }

    /// The global leaderboard (regional replica of the global DB).
    ///
    /// **Inputs:** `game`, `limit`. **Output:** top rows + own row. **Errors:** see [`Api::send`].
    pub fn leaderboard(&self, game: &str, limit: u32) -> Result<Sourced<Leaderboard>, String> {
        self.get(&format!("{game}/leaderboard?limit={limit}"))
    }

    /// Realm chat messages after `after` (`GET …/chat?after=`).
    ///
    /// **Inputs:** `game`, `realm`, `after` – last message id seen (0 = latest messages).
    /// **Output:** messages, oldest first. **Errors:** see [`Api::send`].
    pub fn read_chat(
        &self,
        game: &str,
        realm: &str,
        after: i64,
    ) -> Result<Sourced<Vec<ChatMessage>>, String> {
        self.get(&format!("{game}/realms/{realm}/chat?after={after}"))
    }

    /// Moderator account lookup by nickname prefix (account service, global primary).
    ///
    /// **Inputs:** `nick`. **Output:** matching accounts (masked emails). **Errors:** 403 if not staff.
    pub fn mod_search(&self, nick: &str) -> Result<Sourced<Vec<ModAccount>>, String> {
        let url = reqwest::Url::parse_with_params(
            &format!("{}/mod/accounts", self.account_url),
            &[("nick", nick)],
        )
        .map_err(|e| e.to_string())?;
        self.get(url.as_str())
    }

    /// Opens one account as staff see it (account service, global primary).
    ///
    /// **Inputs:** `id`. **Output:** the account (masked email). **Errors:** 403 if not staff, 404.
    pub fn mod_account(&self, id: i64) -> Result<Sourced<ModAccount>, String> {
        self.get(&format!("{}/mod/accounts/{id}", self.account_url))
    }

    /// Moderator lookup by the start of a character's name, on every realm of a region (realm
    /// replicas).
    ///
    /// **Inputs:** `game` – region's game server; `name`. **Output:** the characters with their
    /// accounts. **Errors:** 403 if not staff.
    pub fn mod_characters(&self, game: &str, name: &str) -> Result<CharacterSearch, String> {
        let url =
            reqwest::Url::parse_with_params(&format!("{game}/mod/characters"), &[("name", name)])
                .map_err(|e| e.to_string())?;
        self.get(url.as_str())
    }

    /// Runs a staff action on an account (`warn`, `mute`, `unmute`, `kick`, …).
    ///
    /// **Inputs:** `id` – target account; `action`; `reason` – audit text.
    /// **Output:** the account after the change. **Errors:** 403 role rule, 404, 409.
    pub fn mod_action(
        &self,
        id: i64,
        action: &str,
        reason: &str,
    ) -> Result<Sourced<ModAccount>, String> {
        let body = StaffActionRequest {
            reason: Some(reason.to_string()),
        };
        self.post(
            &format!("{}/mod/accounts/{id}/{action}", self.account_url),
            &body,
        )
    }

    /// An account's characters, activity and chat on every realm of a region (realm replicas).
    ///
    /// **Inputs:** `game` – region's game server; `id`. **Output:** one view per realm.
    pub fn mod_realms(&self, game: &str, id: i64) -> Result<Vec<RealmModView>, String> {
        self.get(&format!("{game}/mod/accounts/{id}/realms"))
    }

    /// An admin-only account action (`ban`, `unban`) or any moderator action under `/admin`.
    ///
    /// **Inputs:** `id`, `action`, `reason`. **Output:** the account after the change.
    pub fn admin_action(
        &self,
        id: i64,
        action: &str,
        reason: &str,
    ) -> Result<Sourced<ModAccount>, String> {
        let body = StaffActionRequest {
            reason: Some(reason.to_string()),
        };
        self.post(
            &format!("{}/admin/accounts/{id}/{action}", self.account_url),
            &body,
        )
    }

    /// Changes an account's role (`player` or `moderator`).
    ///
    /// **Inputs:** `id`, `role`. **Output:** the account after the change.
    pub fn set_role(&self, id: i64, role: &str) -> Result<Sourced<ModAccount>, String> {
        let body = RoleChangeRequest {
            role: role.to_string(),
        };
        self.send(
            self.http
                .put(format!("{}/admin/accounts/{id}/role", self.account_url))
                .json(&body),
        )
    }

    /// Deletes an account everywhere with two-phase commit.
    ///
    /// **Inputs:** `id`. **Output:** the participants and the result.
    pub fn delete_account(&self, id: i64) -> Result<Sourced<DeleteAccountResult>, String> {
        self.delete(&format!("{}/admin/accounts/{id}", self.account_url))
    }

    /// World entities of a realm (realm primary).
    ///
    /// **Inputs:** `game`, `realm`. **Output:** the entities.
    pub fn entities(&self, game: &str, realm: &str) -> Result<Sourced<Vec<WorldEntity>>, String> {
        self.get(&format!("{game}/admin/realms/{realm}/entities"))
    }

    /// Spawns a world entity.
    ///
    /// **Inputs:** `game`, `realm`, `req`. **Output:** the new entity.
    pub fn spawn_entity(
        &self,
        game: &str,
        realm: &str,
        req: &SpawnEntityRequest,
    ) -> Result<Sourced<WorldEntity>, String> {
        self.post(&format!("{game}/admin/realms/{realm}/entities"), req)
    }

    /// Edits a world entity.
    ///
    /// **Inputs:** `game`, `realm`, `id`, `req`. **Output:** the entity after the change.
    pub fn edit_entity(
        &self,
        game: &str,
        realm: &str,
        id: i64,
        req: &EditEntityRequest,
    ) -> Result<Sourced<WorldEntity>, String> {
        self.patch(&format!("{game}/admin/realms/{realm}/entities/{id}"), req)
    }

    /// Deletes a world entity.
    ///
    /// **Inputs:** `game`, `realm`, `id`. **Output:** none.
    pub fn delete_entity(&self, game: &str, realm: &str, id: i64) -> Result<(), String> {
        self.delete(&format!("{game}/admin/realms/{realm}/entities/{id}"))
    }

    /// The backups of a realm. **Inputs:** `game`, `realm`. **Output:** the list.
    /// **Errors:** see [`Api::send`].
    pub fn backups(&self, game: &str, realm: &str) -> Result<BackupList, String> {
        self.get(&format!("{game}/admin/realms/{realm}/backups"))
    }

    /// Makes a backup of a realm now. **Inputs:** `game`, `realm`. **Output:** the backup.
    /// **Errors:** see [`Api::send`].
    pub fn create_backup(&self, game: &str, realm: &str) -> Result<BackupInfo, String> {
        self.post(&format!("{game}/admin/realms/{realm}/backups"), &())
    }

    /// Starts restoring a realm from a backup. The list of backups shows how it goes on.
    ///
    /// **Inputs:** `game`, `realm`, `id`. **Output:** none. **Errors:** see [`Api::send`].
    pub fn restore_backup(&self, game: &str, realm: &str, id: &str) -> Result<(), String> {
        let path = format!("{game}/admin/realms/{realm}/backups/{id}/restore");
        self.post(&path, &())
    }

    /// Deletes a backup. **Inputs:** `game`, `realm`, `id`. **Output:** none.
    /// **Errors:** see [`Api::send`].
    pub fn delete_backup(&self, game: &str, realm: &str, id: &str) -> Result<(), String> {
        self.delete(&format!("{game}/admin/realms/{realm}/backups/{id}"))
    }

    /// Cluster status of the global DB and a region's realms (`GET /admin/cluster`).
    ///
    /// **Inputs:** `game` – region's game server. **Output:** one group per cluster.
    pub fn cluster(&self, game: &str) -> Result<Vec<ClusterGroup>, String> {
        self.get(&format!("{game}/admin/cluster"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a region with the given game-server host and port 8082.
    ///
    /// **Inputs:** `host`. **Output:** the [`RegionInfo`].
    fn region(host: Option<&str>) -> RegionInfo {
        RegionInfo {
            id: "na".into(),
            name: "North America".into(),
            game_server_port: 8082,
            game_server_host: host.map(str::to_owned),
            realms: vec![],
        }
    }

    /// Without a host the game server is on the account service's host; with one, on that host.
    #[test]
    fn game_url_uses_the_region_host_when_given() {
        let api = Api::new("http://192.168.1.61:8080/");
        assert_eq!(api.game_url(&region(None)), "http://192.168.1.61:8082");
        assert_eq!(
            api.game_url(&region(Some("192.168.1.63"))),
            "http://192.168.1.63:8082"
        );
    }
}
