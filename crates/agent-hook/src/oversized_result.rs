use crate::{
    adapter::MAX_PROVIDER_BYTES, error::HookError, model::Product, strict_json::StrictValue,
};
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::{Map, Value};
use std::{
    cell::Cell,
    io::{self, Cursor, Read},
    rc::Rc,
};

#[derive(Default)]
struct Budget {
    metadata_bytes: Cell<usize>,
    in_result: Cell<bool>,
}

struct LimitedMetadata<R> {
    reader: R,
    budget: Rc<Budget>,
}

impl<R: Read> Read for LimitedMetadata<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.budget.in_result.get() {
            return self.reader.read(buffer);
        }
        let remaining = MAX_PROVIDER_BYTES.saturating_sub(self.budget.metadata_bytes.get());
        if remaining == 0 {
            return Err(io::Error::other("provider metadata exceeds limit"));
        }
        let limit = buffer.len().min(remaining);
        let read = self.reader.read(&mut buffer[..limit])?;
        self.budget
            .metadata_bytes
            .set(self.budget.metadata_bytes.get() + read);
        Ok(read)
    }
}

pub(crate) fn read_stdin(product: Product, event_arg: Option<&str>) -> Result<Vec<u8>, HookError> {
    let stdin = std::io::stdin();
    let mut reader = stdin.lock();
    let mut prefix = Vec::new();
    reader
        .by_ref()
        .take((MAX_PROVIDER_BYTES + 1) as u64)
        .read_to_end(&mut prefix)
        .map_err(|_| {
            HookError::runtime("provider-input-read-failed", "failed to read hook input")
        })?;
    if prefix.len() <= MAX_PROVIDER_BYTES {
        return Ok(prefix);
    }
    let too_large = || {
        HookError::data(
            "provider-input-too-large",
            "provider hook input exceeds 1 MiB",
        )
    };
    if product != Product::Claude {
        return Err(too_large());
    }
    let budget = Rc::new(Budget::default());
    let input = LimitedMetadata {
        reader: Cursor::new(prefix).chain(reader),
        budget: budget.clone(),
    };
    let mut deserializer = serde_json::Deserializer::from_reader(input);
    let value = SummarySeed(budget)
        .deserialize(&mut deserializer)
        .map_err(|_| too_large())?
        .0;
    deserializer.end().map_err(|_| too_large())?;
    let event =
        crate::adapter::provider_event(value.as_object().ok_or_else(too_large)?, event_arg)?;
    if !matches!(event.as_str(), "PostToolUse" | "PostToolUseFailure")
        || !["tool_response", "error"]
            .iter()
            .any(|key| value.get(*key) == Some(&Value::String("[oversized tool result]".into())))
    {
        return Err(too_large());
    }
    let output = serde_json::to_vec(&value).map_err(|_| too_large())?;
    if output.len() > MAX_PROVIDER_BYTES {
        return Err(too_large());
    }
    Ok(output)
}

struct Summary(Value);
struct SummarySeed(Rc<Budget>);
impl<'de> DeserializeSeed<'de> for SummarySeed {
    type Value = Summary;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        d.deserialize_map(SummaryVisitor(self.0))
    }
}
struct SummaryVisitor(Rc<Budget>);
impl<'de> Visitor<'de> for SummaryVisitor {
    type Value = Summary;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("provider result object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut input: A) -> Result<Summary, A::Error> {
        let mut map = Map::new();
        while let Some(key) = input.next_key::<String>()? {
            if map.contains_key(&key) {
                return Err(serde::de::Error::custom("duplicate object key"));
            }
            let value = if matches!(key.as_str(), "tool_response" | "error") {
                self.0.in_result.set(true);
                input.next_value::<IgnoredAny>()?;
                self.0.in_result.set(false);
                Value::String("[oversized tool result]".into())
            } else {
                input.next_value::<StrictValue>()?.0
            };
            map.insert(key, value);
        }
        Ok(Summary(Value::Object(map)))
    }
}
