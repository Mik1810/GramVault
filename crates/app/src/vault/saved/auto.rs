//! The new files of the Saved Messages, imported by themselves once the user
//! turned that on for this archive: only what came after that moment.
//!
//! How far the chat was looked at is noted together with the files found, so
//! that none is lost or found twice. They wait there for the window to name
//! them, as it does with those chosen by hand, and are then imported as such.
use super::*;
use gramvault_domain::VaultId;

/// Several messages often come together.
const SETTLE: Duration = Duration::from_secs(2);
/// Telegram tells of new messages: this is only for one it did not tell of.
const LOOK_EVERY: Duration = Duration::from_secs(60 * 60);
const LOOK_AGAIN: Duration = Duration::from_secs(30);

/// The one archive the new files go into, and when the user turned it on:
/// turned off and on again, it starts anew.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutoSaved {
    pub vault_id: VaultId,
    pub since: u64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Auto {
    since: u64,
    /// The last message looked at.
    after: i64,
    /// Files after it that have no name yet, without their captions.
    #[serde(default)]
    found: Vec<Value>,
}

impl Auto {
    pub(super) fn has(&self, message: i64) -> bool {
        self.found.iter().any(|file| file["message"] == message)
    }

    pub(super) fn forget(&mut self, message: i64) {
        self.found.retain(|file| file["message"] != message);
    }
}

/// Going back from the newest message to the last one looked at.
#[derive(Default)]
struct Look {
    before: Option<i64>,
    newest: Option<i64>,
    found: Vec<SavedFile>,
}

#[derive(Default)]
pub(super) struct Watch {
    look: Option<Look>,
    /// The next look; None at once.
    at: Option<Instant>,
    /// A message came since the look began.
    heard: bool,
    losses: Option<u64>,
}

impl SavedImport {
    /// A message came to the chat.
    pub(crate) fn heard(&mut self) {
        let soon = Instant::now() + SETTLE;
        self.watch.heard = true;
        self.watch.at = self.watch.at.map(|at| at.min(soon));
    }

    /// The newest file that waits for a name.
    pub(crate) fn unnamed(&self) -> Option<i64> {
        let found = &self.noted.auto.as_ref()?.found;
        found
            .iter()
            .filter_map(|file| file["message"].as_i64())
            .max()
    }

    /// The files that wait for a name, as `saved_files` gives them.
    pub(crate) fn new_files(&self) -> Value {
        json!({ "files": self.noted.auto.as_ref().map_or(&[][..], |auto| &auto.found) })
    }
}

impl LiveVault {
    /// Looks for new files when it is time to, one request at a time. Whether
    /// to go on at once.
    pub(crate) async fn watch_saved(
        &self,
        live: &mut LiveSession,
        import: &mut SavedImport,
        wanted: Option<AutoSaved>,
    ) -> Result<bool, VaultError> {
        let wanted = wanted.filter(|wanted| wanted.vault_id == self.vault());
        let since = wanted.map(|wanted| wanted.since);
        if (import.noted.auto.as_ref()).is_some_and(|auto| Some(auto.since) != since) {
            import.noted.auto = None;
            import.watch = Watch::default();
            import.save()?;
        }
        let Some(since) = since else {
            return Ok(false);
        };
        // What came without a connection is not told of one by one.
        let losses = live.session().losses();
        if import.watch.losses.replace(losses) != Some(losses) {
            import.watch.at = None;
        }
        let now = Instant::now();
        let later = |at: Option<Instant>| at.is_some_and(|at| now < at);
        if import.unread
            || live.session().connection() != Connection::Ready
            || later(import.watch.at)
            || later(import.flood)
        {
            return Ok(false);
        }
        let mut look = import.watch.look.take().unwrap_or_else(|| {
            import.watch.heard = false;
            Look::default()
        });
        let before = live.leave_when_offline(true);
        let answer = self.saved_history(live, import, look.before).await;
        live.leave_when_offline(before);
        import.watch.at = Some(now + LOOK_AGAIN);
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => {
                if let Refusal::Later(Some(wait)) = refusal(&error) {
                    import.flood = Some(now + wait);
                }
                tracing::warn!(event = "saved_look_failed", error = %error);
                return Ok(false);
            }
        };
        let known = import.noted.auto.clone();
        let after = known.as_ref().map_or(0, |auto| auto.after);
        let page = saved::newer(&answer, look.before, after);
        look.newest = look.newest.or(page.newest);
        let mut auto = match known.clone() {
            // From here on.
            None => Auto {
                since,
                after: look.newest.unwrap_or(0),
                found: Vec::new(),
            },
            Some(auto) => {
                look.found.extend(page.files);
                if page.next.is_some() {
                    look.before = page.next;
                    import.watch.look = Some(look);
                    import.watch.at = None;
                    return Ok(true);
                }
                auto
            }
        };
        auto.after = auto.after.max(look.newest.unwrap_or(0));
        for mut file in look.found {
            let origin = Origin {
                chat: None,
                message: file.message,
            };
            let chosen = |item: &Item| item.origin() == origin && item.active();
            if auto.has(file.message)
                || import.noted.items.iter().any(chosen)
                || self.has_saved(import, origin).await?
            {
                continue;
            }
            file.caption = None;
            let mut file = serde_json::to_value(&file).map_err(|_| VaultError::Io)?;
            file["imported"] = json!(false);
            auto.found.push(file);
        }
        if known.as_ref() != Some(&auto) {
            import.noted.auto = Some(auto);
            if let Err(error) = import.save() {
                import.noted.auto = known;
                return Err(error);
            }
        }
        let wait = if import.watch.heard {
            SETTLE
        } else {
            LOOK_EVERY
        };
        import.watch.at = Some(now + wait);
        Ok(false)
    }

    async fn saved_history(
        &self,
        live: &mut LiveSession,
        import: &mut SavedImport,
        before: Option<i64>,
    ) -> Result<Value, LiveError> {
        let account = self.know_chat(live, import, None).await?;
        ask(live, saved::history(account, before)).await
    }
}
