//! Per-call loopback bearer tokens for `squire action` inside `shell`.

use crate::{
    connections::MAX_ATTACHMENTS,
    jobs::{ActionProgress, JobOwner},
    tools::{recorder::clean_staging, AttachmentSlot},
};
use anyhow::{Context, Result};
use base64::Engine;
use serde_json::Value;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Instant,
};
use subtle::ConstantTimeEq;
use tokio_util::sync::CancellationToken;

const MAX_ENDED_TOKENS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VerifyError {
    MissingOrInvalid,
    CallEnded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RecordAttachmentsOutcome {
    Recorded,
    ParentEnded { dropped: Vec<String> },
    LimitExceeded { dropped: Vec<String> },
}

#[derive(Default)]
struct AttachmentJournal {
    ended: bool,
    entries: Vec<(Value, AttachmentSlot)>,
}

pub(crate) struct ShellCallToken {
    token: String,
    pub owner: JobOwner,
    pub cancellation: CancellationToken,
    pub progress: ActionProgress,
    pub deadline: Instant,
    pub call_id: String,
    /// Routine run that minted this shell call token, if any (§1.4).
    pub run: Option<crate::routines::types::RunContext>,
    journal: Mutex<AttachmentJournal>,
}

impl ShellCallToken {
    pub(crate) fn secret(&self) -> &str {
        &self.token
    }

    pub(crate) fn record_attachments(
        &self,
        items: Vec<(Value, AttachmentSlot)>,
    ) -> RecordAttachmentsOutcome {
        let mut journal = self.journal.lock().expect("attachment journal");
        let rejected = if journal.ended {
            Some(true)
        } else if journal.entries.len() + items.len() > MAX_ATTACHMENTS {
            Some(false)
        } else {
            None
        };
        if let Some(parent_ended) = rejected {
            drop(journal);
            let dropped = items.iter().map(|(m, _)| describe_attachment(m)).collect();
            clean_staging(&items.into_iter().map(|(_, s)| s).collect::<Vec<_>>());
            return if parent_ended {
                RecordAttachmentsOutcome::ParentEnded { dropped }
            } else {
                RecordAttachmentsOutcome::LimitExceeded { dropped }
            };
        }
        journal.entries.extend(items);
        RecordAttachmentsOutcome::Recorded
    }

    fn mark_ended_and_drain(&self) -> Vec<(Value, AttachmentSlot)> {
        let mut journal = self.journal.lock().expect("attachment journal");
        journal.ended = true;
        std::mem::take(&mut journal.entries)
    }
}

fn describe_attachment(meta: &Value) -> String {
    let name = meta
        .get("name")
        .or_else(|| meta.get("path"))
        .and_then(Value::as_str)
        .unwrap_or("attachment");
    match meta.get("mimeType").and_then(Value::as_str) {
        Some(mime) if !mime.is_empty() => format!("{name} ({mime})"),
        _ => name.to_string(),
    }
}

#[derive(Default)]
struct RegistryInner {
    active: HashMap<String, Arc<ShellCallToken>>,
    ended: VecDeque<String>,
}

#[derive(Default)]
pub struct TokenRegistry {
    inner: Mutex<RegistryInner>,
}

impl TokenRegistry {
    pub(crate) fn mint(
        self: &Arc<Self>,
        owner: JobOwner,
        cancellation: CancellationToken,
        progress: ActionProgress,
        deadline: Instant,
        call_id: String,
        run: Option<crate::routines::types::RunContext>,
    ) -> Result<TokenGuard> {
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).context("Failed to generate a shell action token")?;
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret);
        let entry = Arc::new(ShellCallToken {
            token: token.clone(),
            owner,
            cancellation,
            progress,
            deadline,
            call_id,
            run,
            journal: Mutex::new(AttachmentJournal::default()),
        });
        self.inner
            .lock()
            .expect("shell token registry")
            .active
            .insert(token, entry.clone());
        Ok(TokenGuard {
            registry: self.clone(),
            token: Some(entry),
        })
    }

    pub(crate) fn verify(
        &self,
        authorization: Option<&str>,
    ) -> std::result::Result<Arc<ShellCallToken>, VerifyError> {
        let presented = authorization
            .and_then(|h| h.strip_prefix("Bearer "))
            .ok_or(VerifyError::MissingOrInvalid)?
            .as_bytes();
        let inner = self.inner.lock().expect("shell token registry");
        if let Some(entry) = inner
            .active
            .iter()
            .find_map(|(k, v)| bool::from(k.as_bytes().ct_eq(presented)).then(|| v.clone()))
        {
            return Ok(entry);
        }
        if inner
            .ended
            .iter()
            .any(|k| bool::from(k.as_bytes().ct_eq(presented)))
        {
            Err(VerifyError::CallEnded)
        } else {
            Err(VerifyError::MissingOrInvalid)
        }
    }

    fn retire(&self, token: &str) {
        let mut inner = self.inner.lock().expect("shell token registry");
        inner.active.remove(token);
        inner.ended.push_back(token.to_string());
        while inner.ended.len() > MAX_ENDED_TOKENS {
            inner.ended.pop_front();
        }
    }
}

pub(crate) struct TokenGuard {
    registry: Arc<TokenRegistry>,
    token: Option<Arc<ShellCallToken>>,
}

impl TokenGuard {
    pub(crate) fn secret(&self) -> &str {
        self.token.as_ref().expect("token present").secret()
    }

    pub(crate) fn finish_and_drain(mut self) -> Vec<(Value, AttachmentSlot)> {
        let entry = self.token.take().expect("token present");
        self.registry.retire(entry.secret());
        entry.mark_ended_and_drain()
    }
}

impl Drop for TokenGuard {
    fn drop(&mut self) {
        if let Some(entry) = self.token.take() {
            self.registry.retire(entry.secret());
            let slots: Vec<AttachmentSlot> = entry
                .mark_ended_and_drain()
                .into_iter()
                .map(|(_, s)| s)
                .collect();
            clean_staging(&slots);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;
    use tempfile::TempDir;

    #[test]
    fn mint_verify_retire_and_ended_409() {
        let registry = Arc::new(TokenRegistry::default());
        let guard = registry
            .mint(
                JobOwner::Conversation("c1".into()),
                CancellationToken::new(),
                ActionProgress::default(),
                Instant::now() + Duration::from_secs(60),
                "call-1".into(),
                None,
            )
            .unwrap();
        let header = format!("Bearer {}", guard.secret());
        assert_eq!(
            registry.verify(None).err(),
            Some(VerifyError::MissingOrInvalid)
        );
        assert_eq!(
            registry.verify(Some("Bearer wrong")).err(),
            Some(VerifyError::MissingOrInvalid)
        );
        assert_eq!(
            registry.verify(Some(&header)).unwrap().owner,
            JobOwner::Conversation("c1".into())
        );
        assert!(guard.finish_and_drain().is_empty());
        assert_eq!(
            registry.verify(Some(&header)).err(),
            Some(VerifyError::CallEnded)
        );
    }

    #[test]
    fn attachment_journal_enforces_cap_and_reports_dropped_after_end() {
        let registry = Arc::new(TokenRegistry::default());
        let guard = registry
            .mint(
                JobOwner::Thread("t1".into()),
                CancellationToken::new(),
                ActionProgress::default(),
                Instant::now() + Duration::from_secs(60),
                "call-2".into(),
                None,
            )
            .unwrap();
        let verified = registry
            .verify(Some(&format!("Bearer {}", guard.secret())))
            .unwrap();

        let batch: Vec<_> = (0..MAX_ATTACHMENTS)
            .map(|i| {
                (
                    json!({ "path": format!("/tmp/f{i}.png"), "mimeType": "image/png" }),
                    AttachmentSlot::default(),
                )
            })
            .collect();
        assert_eq!(
            verified.record_attachments(batch),
            RecordAttachmentsOutcome::Recorded
        );

        let overflow_path = TempDir::new().unwrap().keep();
        let overflow = vec![(
            json!({ "path": "/tmp/overflow.png", "mimeType": "image/png" }),
            AttachmentSlot {
                staging: Some(overflow_path.clone()),
                bytes: None,
            },
        )];
        assert_eq!(
            verified.record_attachments(overflow),
            RecordAttachmentsOutcome::LimitExceeded {
                dropped: vec!["/tmp/overflow.png (image/png)".into()]
            }
        );
        assert!(!overflow_path.exists());
        assert_eq!(guard.finish_and_drain().len(), MAX_ATTACHMENTS);

        let late_path = TempDir::new().unwrap().keep();
        let late = vec![(
            json!({ "path": "/tmp/late.png", "mimeType": "image/png" }),
            AttachmentSlot {
                staging: Some(late_path.clone()),
                bytes: None,
            },
        )];
        assert_eq!(
            verified.record_attachments(late),
            RecordAttachmentsOutcome::ParentEnded {
                dropped: vec!["/tmp/late.png (image/png)".into()]
            }
        );
        assert!(!late_path.exists());
    }
}
