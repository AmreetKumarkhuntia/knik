//! Maps Telegram senders to user ids, which Postgres keeps across restarts, and keeps each user's active
//! conversation.

use std::collections::HashMap;
use std::sync::Mutex;

use knik_core::db::users;
use tracing::{info, warn};

/// The `source` of the bot's users and conversations.
pub const SOURCE: &str = "telegram";

/// A user as they were when their message came in.
#[derive(Clone, Debug, PartialEq)]
pub struct Identity {
    pub user_id: String,
    pub conversation_id: Option<String>,
    session_version: u64,
}

/// A sender's id comes from their users row, looked up once and then cached.
///
/// While Postgres is unreachable a sender gets a stand-in id kept in memory, so the bot keeps answering; each later
/// message looks the sender up again, and once that works they move to their stored id. Nothing is saved under a
/// stand-in id (a conversation needs a stored owner), so the move loses no history.
#[derive(Default)]
pub struct UserIdentities {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// By sender id.
    users: HashMap<String, User>,
    /// By user id.
    sessions: HashMap<String, Session>,
    warned_unavailable: bool,
}

#[derive(Clone)]
struct User {
    id: String,
    stand_in: bool,
}

#[derive(Clone, Default)]
struct Session {
    conversation_id: Option<String>,
    /// Changes whenever the conversation is set or cleared, even to the value it already had.
    version: u64,
    chat_id: Option<String>,
}

impl State {
    fn identity(&self, user_id: &str) -> Identity {
        let session = self.sessions.get(user_id).cloned().unwrap_or_default();
        Identity {
            user_id: user_id.to_string(),
            conversation_id: session.conversation_id,
            session_version: session.version,
        }
    }

    fn set_conversation(&mut self, user_id: &str, conversation_id: Option<String>) {
        let session = self.sessions.entry(user_id.to_string()).or_default();
        session.conversation_id = conversation_id;
        session.version += 1;
    }
}

impl UserIdentities {
    pub async fn resolve(&self, sender_id: &str, sender_name: Option<&str>) -> Identity {
        {
            let state = self.state.lock().unwrap();
            if let Some(user) = state.users.get(sender_id).filter(|user| !user.stand_in) {
                return state.identity(&user.id);
            }
        }
        let stored = match users::get_or_create(SOURCE, sender_id, sender_name).await {
            Ok(user) => {
                self.state.lock().unwrap().warned_unavailable = false;
                Some(user.id)
            }
            Err(e) => {
                // Once per outage: every message from a sender with a stand-in id tries again.
                if !std::mem::replace(&mut self.state.lock().unwrap().warned_unavailable, true) {
                    warn!("Bot users cannot be looked up, database unavailable; using temporary ids: {e}");
                }
                None
            }
        };
        self.settle(sender_id, stored)
    }

    /// Records the outcome of a lookup. Two lookups of one sender may overlap; both callers get the same id.
    pub(crate) fn settle(&self, sender_id: &str, stored: Option<String>) -> Identity {
        let mut state = self.state.lock().unwrap();
        let user = match (stored, state.users.get(sender_id)) {
            (Some(id), known) => {
                if let Some(known) = known.filter(|known| known.id != id) {
                    info!("Sender {sender_id} moved from stand-in id {} to stored id {id}", known.id);
                }
                User { id, stand_in: false }
            }
            (None, Some(known)) => known.clone(),
            (None, None) => User { id: users::new_user_id(), stand_in: true },
        };
        let identity = state.identity(&user.id);
        state.users.insert(sender_id.to_string(), user);
        identity
    }

    /// The id of a sender seen before.
    pub fn user_id(&self, sender_id: &str) -> Option<String> {
        self.state.lock().unwrap().users.get(sender_id).map(|user| user.id.clone())
    }

    pub fn conversation_id(&self, user_id: &str) -> Option<String> {
        self.state.lock().unwrap().identity(user_id).conversation_id
    }

    pub fn set_conversation_id(&self, user_id: &str, conversation_id: Option<&str>) {
        self.state.lock().unwrap().set_conversation(user_id, conversation_id.map(String::from));
    }

    /// Moves the user to the conversation their reply was saved to, unless a /new or /resume since `identity` was
    /// resolved moved them on; their choice wins over the reply's.
    pub fn follow_reply(&self, identity: &Identity, conversation_id: Option<String>) {
        let mut state = self.state.lock().unwrap();
        let moved = state.identity(&identity.user_id).session_version != identity.session_version;
        if conversation_id.is_some() && conversation_id != identity.conversation_id && !moved {
            state.set_conversation(&identity.user_id, conversation_id);
        }
    }

    /// The chat the user last wrote to the AI from.
    pub fn chat_id(&self, user_id: &str) -> Option<String> {
        self.state.lock().unwrap().sessions.get(user_id)?.chat_id.clone()
    }

    pub fn set_chat_id(&self, user_id: &str, chat_id: &str) {
        let mut state = self.state.lock().unwrap();
        state.sessions.entry(user_id.to_string()).or_default().chat_id = Some(chat_id.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stand_in_id_lasts_until_the_stored_one_is_known() {
        let identities = UserIdentities::default();
        let stand_in = identities.settle("42", None);
        assert!(stand_in.user_id.starts_with("usr_"));
        assert_eq!(identities.settle("42", None), stand_in);
        assert_ne!(identities.settle("77", None).user_id, stand_in.user_id);

        assert_eq!(identities.settle("42", Some("usr_stored".into())).user_id, "usr_stored");
        // A lookup that failed while another one succeeded does not bring a stand-in back.
        assert_eq!(identities.settle("42", None).user_id, "usr_stored");
        assert_eq!(identities.user_id("42").as_deref(), Some("usr_stored"));
        assert_eq!(identities.user_id("never seen"), None);
    }

    #[test]
    fn a_choice_made_during_a_reply_wins_over_the_replys_conversation() {
        let identities = UserIdentities::default();
        let before = identities.settle("42", Some("usr_1".into()));
        identities.follow_reply(&before, Some("conv_1".into()));
        assert_eq!(identities.conversation_id("usr_1").as_deref(), Some("conv_1"));

        // Clearing an already empty session is a choice too.
        identities.set_conversation_id("usr_1", None);
        let empty = identities.settle("42", None);
        identities.set_conversation_id("usr_1", None);
        identities.follow_reply(&empty, Some("conv_2".into()));
        assert_eq!(identities.conversation_id("usr_1"), None);
    }
}
