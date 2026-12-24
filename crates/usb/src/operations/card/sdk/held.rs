//! Stock calls through a query slot that stays borrowed for a whole operation. The
//! calls are the stock ones; what is saved is borrowing and proving around each one.
use super::*;
use crate::{
    error::ProtocolError,
    ff80::commands::diagnostic::{CommandStatus, DiagnosticReply, DiagnosticTag},
    operations::borrowed::expand,
};

/// How long a file call may take until its completion counts as unknown.
const COMPLETION: Duration = Duration::from_secs(30);

impl Host<'_> {
    /// One checked sequence; writes are split to the selected limit. Replies follow
    /// the order of `commands`.
    async fn sequence(&mut self, commands: Vec<SequenceCommand>) -> Result<Vec<Vec<u8>>> {
        let program = expand(commands, self.limits.write)?;
        let mut replies = self.session.sequence(program.commands, self.limits).await?;
        Ok(program
            .first
            .into_iter()
            .map(|i| std::mem::take(&mut replies[i]))
            .collect())
    }
}

/// A caller that stops waiting drops the operation between two exchanges, where the
/// session itself notices nothing: the slot stays borrowed, so no other query may follow.
impl Drop for Sdk<'_, '_> {
    fn drop(&mut self) {
        if self.host.held {
            self.host.session.invalidate_completion();
        }
    }
}

impl Sdk<'_, '_> {
    /// Borrow the query slot for all calls until `release`. The session belongs to
    /// this operation, so nobody else can send a query meanwhile.
    pub(in super::super) async fn hold(&mut self) -> Result<()> {
        let stock = words(&[self.p.stock_callback]);
        let borrowed = words(&[self.p.dispatcher]);
        let replies = self
            .host
            .sequence(vec![
                read(self.slot, 4, Some(stock))?,
                read(self.p.query_output, 8, None)?,
                read(self.p.request, REQUEST_BYTES, Some(self.request.clone()))?,
                write(self.slot, borrowed.clone()),
                read(self.slot, 4, Some(borrowed))?,
            ])
            .await?;
        self.outputs = replies[1].clone();
        self.host.held = true;
        Ok(())
    }

    /// Give the query slot and its output cell back and prove it.
    pub(in super::super) async fn release(&mut self) -> Result<()> {
        if !self.host.held {
            return Ok(());
        }
        let stock = words(&[self.p.stock_callback]);
        let borrowed = words(&[self.p.dispatcher]);
        let outputs = self.outputs.clone();
        self.host
            .sequence(vec![
                read(self.slot, 4, Some(borrowed))?,
                write(self.slot, stock.clone()),
                write(self.p.query_output, outputs.clone()),
                read(self.slot, 4, Some(stock))?,
                read(self.p.query_output, 8, Some(outputs))?,
            ])
            .await?;
        self.host.held = false;
        Ok(())
    }

    /// One stock call through the held slot; `before` runs ahead of it and `after` is
    /// read behind it, all in one sequence. The dispatcher clears the request's first
    /// word when it has taken the call.
    pub(super) async fn call_with(
        &mut self,
        target: u32,
        args: &[u32],
        before: Vec<SequenceCommand>,
        after: Option<(u32, u32)>,
    ) -> Result<Vec<u8>> {
        require(
            args.len() <= 6 && self.host.held,
            "Too many stock call arguments, or the query slot is not held",
        )?;
        let mut w = vec![0; 9];
        w[0] = target;
        w[1..1 + args.len()].copy_from_slice(args);
        let request = words(&w);
        let mut consumed = request.clone();
        consumed[..4].fill(0);
        let query = before.len() + 1;
        let mut commands = before;
        commands.push(write(self.p.request, request));
        commands.push(SequenceCommand::Query {
            tag: DiagnosticTag::Research(0),
            statuses: None,
        });
        // A file call shows by its completion words that it was taken; any other call
        // shows it by the request area.
        commands.push(match after {
            Some((address, size)) => read(address, size, None)?,
            None => read(self.p.request, REQUEST_BYTES, Some(consumed.clone()))?,
        });
        let mut replies = self.host.sequence(commands).await?;
        self.request = consumed;
        let result = replies.pop().expect("one reply per command");
        match DiagnosticReply::decode(replies[query].clone(), 0x450006)?.status {
            CommandStatus::Success => Ok(result),
            CommandStatus::DeviceError { .. } => Err(ProtocolError::ExpectationMismatch.into()),
        }
    }

    /// One synchronous stock call whose result is not wanted.
    pub(super) async fn call(&mut self, target: u32, args: &[u32]) -> Result<()> {
        self.call_with(target, args, Vec::new(), None).await?;
        Ok(())
    }

    /// One asynchronous stock call up to its completion words.
    pub(super) async fn run(
        &mut self,
        mut before: Vec<SequenceCommand>,
        target: u32,
        arguments: &[u32],
        value_required: bool,
    ) -> Result<(u32, u32)> {
        require(!self.pending, "A card callback is outstanding")?;
        before.push(write(self.p.status, words(&[SENTINEL])));
        if value_required {
            before.push(write(self.p.value, words(&[SENTINEL])));
        }
        let (status_at, value_at) = (self.p.status, self.p.value);
        let low = status_at.min(value_at);
        let span = status_at.max(value_at) - low + 4;
        let near = span <= 256;
        let after = if near { (low, span) } else { (status_at, 4) };
        self.pending = true;
        self.receipt.file_calls += 1;
        let raw = self
            .call_with(target, arguments, before, Some(after))
            .await?;
        let status = u32_at(&raw, (status_at - after.0) as usize);
        let value = if near {
            u32_at(&raw, (value_at - low) as usize)
        } else {
            SENTINEL
        };
        let done = status != SENTINEL
            && !half_written(status)
            && (!value_required || status != 0 || value != SENTINEL)
            && (!value_required || !half_written(value));
        if done {
            self.pending = false;
            return Ok((status, value));
        }
        self.completion(value_required).await
    }

    /// Both completion words in one read when they are near each other.
    async fn status_and_value(&mut self) -> Result<(u32, u32)> {
        let (status, value) = (self.p.status, self.p.value);
        let low = status.min(value);
        let span = status.max(value) - low + 4;
        if span <= 256 {
            let raw = self.host.read(low, span).await?;
            return Ok((
                u32_at(&raw, (status - low) as usize),
                u32_at(&raw, (value - low) as usize),
            ));
        }
        Ok((self.host.word(status).await?, self.host.word(value).await?))
    }

    async fn completion(&mut self, value_required: bool) -> Result<(u32, u32)> {
        let deadline = Instant::now() + COMPLETION;
        let mut polls = 0;
        let mut before = None;
        loop {
            let (status, value) = self.status_and_value().await?;
            if (half_written(status) || value_required && half_written(value))
                && before != Some((status, value))
            {
                // Read again at once; the same words twice are what the camera means.
                before = Some((status, value));
                continue;
            }
            if status != SENTINEL && (!value_required || status != 0 || value != SENTINEL) {
                self.pending = false;
                return Ok((status, value));
            }
            if Instant::now() >= deadline {
                self.host.session.invalidate_completion();
                return Err(fail("SDK callback completion unknown; retain RAM"));
            }
            // At once first, then backing off to 10 ms.
            let delay = match polls {
                0..=3 => 0,
                4..=15 => 1,
                16..=40 => 3,
                _ => 10,
            };
            polls += 1;
            self.receipt.polls += 1;
            if delay > 0 {
                futures_timer::Delay::new(Duration::from_millis(delay)).await;
            }
        }
    }
}

/// A client that disappeared during an operation (a pulled cable, a killed process)
/// leaves the query slot borrowed. Its slot holds our dispatcher, every other callback is
/// stock, and the dispatcher has taken the last request: then nobody uses the slot any
/// more, and the stock callback goes back. Anything else is left alone. The buffers of
/// that client stay allocated until the camera restarts, since a card transfer into
/// them may still be running.
pub(super) async fn recover_slot(
    host: &mut Host<'_>,
    p: &StockSdk,
    slot: u32,
    table: &mut [u8],
    request: &[u8],
) -> Result<bool> {
    let at = p.callback_offset as usize;
    let borrowed = words(&[p.dispatcher]);
    if table.get(at..at + 4) != Some(&borrowed[..])
        || u32_at(request, 0) != 0
        || u32_at(request, 32) != 0
    {
        return Ok(false);
    }
    let mut stock = table.to_vec();
    stock[at..at + 4].copy_from_slice(&p.stock_callback.to_le_bytes());
    if format!("{:x}", Sha256::digest(&stock)) != p.table_sha256 {
        return Ok(false);
    }
    // A file call that was under way still reports here. Let it, for as long as its own
    // client would have, so that its answer is not taken for one of ours. When it never
    // does, the call had not been sent.
    let deadline = Instant::now() + COMPLETION;
    while host.word(p.status).await? == SENTINEL && Instant::now() < deadline {
        futures_timer::Delay::new(Duration::from_millis(20)).await;
    }
    let callback = words(&[p.stock_callback]);
    host.sequence(vec![
        read(p.request, REQUEST_BYTES, Some(request.to_vec()))?,
        read(slot, 4, Some(borrowed))?,
        write(slot, callback.clone()),
        read(slot, 4, Some(callback))?,
    ])
    .await?;
    table.copy_from_slice(&stock);
    Ok(true)
}
