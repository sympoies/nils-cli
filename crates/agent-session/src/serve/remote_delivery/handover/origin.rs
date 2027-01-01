//! The caller's credential never leaves its host. Only a live origin
//! request can authorize new observations and preparation.
use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

pub(super) fn encode(caller: &Identity) -> Result<String, Failure> {
    let json = serde_json::to_vec(caller).map_err(|_| Failure::unauthorized())?;
    let value = URL_SAFE_NO_PAD.encode(json);
    if value.len() > wire::CALLER {
        return Err(Failure::invalid(431));
    }
    Ok(value)
}

pub(super) struct Active<'a> {
    receiver: &'a Receiver,
    key: uuid::Uuid,
    pub encoded: String,
}

impl Drop for Active<'_> {
    fn drop(&mut self) {
        if let Ok(mut origins) = self.receiver.origins.lock() {
            origins.remove(&self.key);
        }
    }
}

impl Receiver {
    pub(super) fn authorize(
        &self,
        id: &str,
        token: &str,
        route: &str,
        bytes: &[u8],
    ) -> Result<Active<'_>, Failure> {
        let deadline = Instant::now() + Duration::from_secs(120);
        self.relay
            .as_ref()
            .filter(|v| v.machine == self.machine)
            .ok_or_else(Failure::unavailable)?;
        let authority = crate::lock_exact_session_authority(&self.context, id)
            .map_err(|_| Failure::unauthorized())?
            .ok_or_else(Failure::unauthorized)?;
        let registry = coordination::lock_registry_observational(&self.context).map_err(|e| {
            if e.code() == "coordination-lock-timeout" {
                Failure::new(503, "coordination-lock-timeout")
            } else {
                Failure::unavailable()
            }
        })?;
        let caller = coordination::handover::origin(
            &self.context,
            &self.machine,
            &authority,
            &registry,
            token,
        )
        .map_err(|_| Failure::unauthorized())?;
        let encoded = encode(&caller)?;
        let (op, _) = wire::client(bytes, route, &caller, &self.owner)?;
        let mut origins = self.origins.lock().map_err(|_| Failure::unavailable())?;
        origins.retain(|_, v| v.deadline > Instant::now());
        if origins
            .values()
            .any(|o| o.digest == op.digest && o.caller != caller)
        {
            return Err(Failure::new(409, "handover-binding-conflict"));
        }
        if origins.len() >= 256 || Instant::now() >= deadline {
            return Err(Failure::unavailable());
        }
        let key = uuid::Uuid::now_v7();
        origins.insert(
            key,
            Origin {
                digest: op.digest,
                caller,
                deadline,
                credential_digest: coordination::digest_bytes(token.as_bytes()),
            },
        );
        Ok(Active {
            receiver: self,
            key,
            encoded,
        })
    }

    pub(super) fn credential(&self, op: &Operation) -> Result<Option<String>, Failure> {
        if op.caller.machine != self.machine {
            return Ok(None);
        }
        let path = coordination::capability_path(
            &self.context,
            &op.caller.session_id,
            &op.caller.session_incarnation,
        );
        let bytes =
            coordination::read_private_file(&path, 512).map_err(|_| Failure::unauthorized())?;
        let token = std::str::from_utf8(&bytes)
            .map_err(|_| Failure::unauthorized())?
            .trim();
        if !self.active(op, Some(token)) {
            return Err(Failure::unauthorized());
        }
        Ok(Some(token.to_owned()))
    }

    pub(super) fn active(&self, op: &Operation, token: Option<&str>) -> bool {
        if op.caller.machine != self.machine {
            return true;
        }
        self.origins.lock().is_ok_and(|origins| {
            origins.values().any(|o| {
                o.digest == op.digest
                    && o.caller == op.caller
                    && o.deadline > Instant::now()
                    && token.is_some_and(|t| {
                        super::super::constant_time_eq(
                            &coordination::digest_bytes(t.as_bytes()),
                            &o.credential_digest,
                        )
                    })
            })
        })
    }
}
