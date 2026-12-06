//! Attribute-level operations: decode/encode through the codec, coerce to the
//! declared type, enforce range and policy, then hand the raw value to an adapter.

use crate::adapter::{EngineAdapter, Session, Undo, WriteMode};
use crate::error::{Error, Result};
use crate::model::Attribute;
use crate::value::Value;

#[derive(Debug, Clone, Copy, Default)]
pub struct WriteOpts {
    /// Treat the input as a delta added to the current value.
    pub add: bool,
    /// Skip the range check (the type check still applies).
    pub force: bool,
    /// Compute and validate the write but do not perform it.
    pub dry_run: bool,
}

#[derive(Debug, Clone)]
pub struct WriteOutcome {
    /// Logical (decoded) value before the write.
    pub previous: Value,
    /// Logical value that was (or, for a dry run, would be) written.
    pub next: Value,
    /// `None` for a dry run, or when the value was already what was asked for.
    pub undo: Option<Undo>,
}

pub fn read_attribute(a: &dyn EngineAdapter, s: &Session, attr: &Attribute) -> Result<Value> {
    let raw = a.read(s, &attr.bind.locator)?;
    let decoded = attr.bind.codec.decode(raw)?;
    attr.coerce(decoded)
}

pub fn write_attribute(
    a: &dyn EngineAdapter,
    s: &Session,
    attr: &Attribute,
    input: Value,
    opts: WriteOpts,
) -> Result<WriteOutcome> {
    if attr.bind.policy.read_only {
        return Err(Error::Safety(format!(
            "attribute `{}` is marked read_only in its profile",
            attr.id
        )));
    }
    let previous = read_attribute(a, s, attr)?;
    let input = attr.coerce(input)?;
    let mut next = if opts.add {
        WriteMode::Add.resolve(&previous, input)?
    } else {
        input
    };
    next = attr.coerce(next)?;
    if attr.bind.policy.clamp {
        next = attr.clamp(next);
    } else if !opts.force {
        attr.check_range(&next)?;
    }
    // Nothing to do (or a dry run): never touch the target.
    if opts.dry_run || next == previous {
        return Ok(WriteOutcome {
            previous,
            next,
            undo: None,
        });
    }
    let raw = attr.bind.codec.encode(next.clone())?;
    let undo = a.write(s, &attr.bind.locator, raw, WriteMode::Set)?;
    Ok(WriteOutcome {
        previous,
        next,
        undo: Some(undo),
    })
}
