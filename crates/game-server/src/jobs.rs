//! Database work of the 2D world. The loop in [`crate::socket`] never waits for a database: it starts
//! these jobs, and each reports back with [`Event::Done`]. Friend requests and invitations have
//! theirs in [`crate::friends`] and [`crate::guild`].

use std::sync::Arc;

use common::error::AppError;
use common::world_msg::{Progress, SaveKind, ServerMsg};

use crate::chat::store_chat;
use crate::friends::are_friends;
use crate::moderation::character_owner;
use crate::play::{Trade, TradeMode, trade_with_retry, train};
use crate::realms::public_character;
use crate::saves::Save;
use crate::socket::Event;
use crate::state::{AppState, RealmHandle};
use crate::tick::Input;

/// What a player is told when a job fails: rule violations as they are, database trouble in
/// general terms.
///
/// **Inputs:** `e`. **Output:** the text.
pub(crate) fn explain(e: &AppError) -> String {
    if e.status().is_client_error() {
        return e.to_string();
    }
    tracing::warn!(error = %e, "world job failed");
    "the database is unavailable right now".to_string()
}

/// Sends the outcome of a job to the players.
///
/// **Inputs:** `realm`; `by` – who started it; `done` – the messages by character, or why it was
/// refused. **Output:** none.
pub(crate) async fn report(
    realm: &RealmHandle,
    by: i64,
    done: Result<Vec<(i64, ServerMsg)>, AppError>,
) {
    let refused = |e| vec![(by, ServerMsg::Notice { text: explain(&e) })];
    let event = Event::Done {
        replies: done.unwrap_or_else(refused),
        input: None,
    };
    realm.world.post(event).await;
}

/// Commits a training session on the realm primary and reports back to the loop.
///
/// **Inputs:** `realm`, `character_id`, `skill_id`. **Output:** none.
pub(crate) async fn run_training(realm: Arc<RealmHandle>, character_id: i64, skill_id: i16) {
    let mut save = Save::start(&realm, character_id, SaveKind::Training).await;
    let primary = realm.primary();
    let trained = train(&primary.pool, character_id, skill_id).await;
    save.end(&primary.name, trained.is_ok()).await;
    let (replies, result) = match trained {
        Ok((character, gained_xp)) => {
            let reply = ServerMsg::Trained {
                gained_xp,
                progress: Progress::of(&character, skill_id),
                source: primary.name,
            };
            (vec![(character_id, reply)], Ok(()))
        }
        Err(e) => (Vec::new(), Err(explain(&e))),
    };
    let done = Event::Done {
        replies,
        input: Some(Input::Trained(character_id, result)),
    };
    realm.world.post(done).await;
    save.follow().await;
}

/// Moves gold between two players (ordered locks and retries, Part 1 §4.3) and tells both.
///
/// **Inputs:** `realm`; `from`, `to` – characters in the world; `amount` – more than 0.
/// **Output:** none.
pub(crate) async fn run_trade(realm: Arc<RealmHandle>, from: i64, to: i64, amount: i64) {
    let mut save = Save::start(&realm, from, SaveKind::Trade).await;
    let primary = realm.primary();
    let trade = Trade {
        // The connection already proved that `from` belongs to the player.
        owner: None,
        from,
        to,
        amount,
    };
    let (result, _) = trade_with_retry(&primary.pool, trade, TradeMode::game()).await;
    save.end(&primary.name, result.is_ok()).await;
    let replies = match result {
        Ok(r) => [(from, r.from_gold), (to, r.to_gold)]
            .map(|(id, gold)| {
                let msg = ServerMsg::Traded {
                    from,
                    to,
                    amount,
                    gold,
                    attempts: r.attempts,
                    source: primary.name.clone(),
                };
                (id, msg)
            })
            .into(),
        Err(e) => vec![(from, ServerMsg::Notice { text: explain(&e) })],
    };
    let done = Event::Done {
        replies,
        input: None,
    };
    realm.world.post(done).await;
    save.follow().await;
}

/// Reads another player's public details, for staff also the account, and sends them.
///
/// **Inputs:** `st`, `realm`; `staff` – whether a staff member asks; `by` – who asks; `id` – whom
/// about. **Output:** none.
pub(crate) async fn run_inspect(
    st: AppState,
    realm: Arc<RealmHandle>,
    staff: bool,
    by: i64,
    id: i64,
) {
    let primary = realm.primary();
    let profiles = &st.profile_replica;
    let read = async {
        let character = public_character(&primary.pool, id).await?;
        let owner = if staff {
            Some(character_owner(&primary.pool, profiles, id).await?)
        } else {
            None
        };
        let friend = match (realm.world.visitor(by), realm.world.visitor(id)) {
            // Without the replica the popup still works; asking a friend again is refused later.
            (Some(a), Some(b)) => are_friends(profiles, a.account_id, b.account_id)
                .await
                .unwrap_or(false),
            _ => false,
        };
        Ok::<_, AppError>((character, owner, friend))
    };
    let msg = match read.await {
        Ok((character, owner, friend)) => ServerMsg::Inspected {
            character,
            source: primary.name,
            owner,
            friend,
        },
        Err(e) => ServerMsg::Notice { text: explain(&e) },
    };
    let done = Event::Done {
        replies: vec![(by, msg)],
        input: None,
    };
    realm.world.post(done).await;
}

/// Stores a chat message on the realm primary and reports back to the loop.
///
/// **Inputs:** `realm`; `character_id` – the speaker; `body`. **Output:** none.
pub(crate) async fn run_chat(realm: Arc<RealmHandle>, character_id: i64, body: String) {
    let mut save = Save::start(&realm, character_id, SaveKind::Chat).await;
    let primary = realm.primary();
    let stored = store_chat(&primary.pool, character_id, &body).await;
    save.end(&primary.name, stored.is_ok()).await;
    let done = Event::Done {
        replies: Vec::new(),
        input: Some(Input::ChatStored(
            character_id,
            stored.map_err(|e| explain(&e)),
        )),
    };
    realm.world.post(done).await;
    save.follow().await;
}
