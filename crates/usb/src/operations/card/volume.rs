//! A bounded file transaction owns its reservation until explicit close.
//! Close before releasing its ff80 session to another client.
use super::*;
use crate::ff80::SessionState;

enum Backend<'a> {
    Sdk(sdk::Sdk<'a, 'a>),
    Mailbox(mailbox::Mailbox<'a>),
}

pub struct Volume<'a> {
    backend: Backend<'a>,
    usable: bool,
}

impl<'a> Volume<'a> {
    pub fn set_query_trigger(&mut self, trigger: QueryTrigger) -> Result<()> {
        match &mut self.backend {
            Backend::Mailbox(service) => {
                service.trigger = Some(trigger);
                Ok(())
            }
            Backend::Sdk(_) => Err(fail("Query trigger requires an owned file service")),
        }
    }
    pub async fn attach(
        session: &'a mut Session,
        limits: DebugMemoryLimits,
        capability: &'a FirmwareCard,
        io: Option<&'a mut dyn BufferIo>,
        mailbox_hint: Option<u32>,
    ) -> Result<Self> {
        let mut host = Host::new(session, limits, io);
        verify(&mut host, capability).await?;
        let backend = match &capability.mechanism {
            Mechanism::StockSdk(p) => Backend::Sdk(sdk::prepare(host, p).await?),
            Mechanism::Mailbox {
                search_address,
                search_bytes,
                address_alias,
                build,
            } => Backend::Mailbox(
                mailbox::prepare(
                    host,
                    *search_address,
                    *search_bytes,
                    *address_alias,
                    *build,
                    mailbox_hint,
                )
                .await?,
            ),
            // An installed provider is entered through the stock CMD callback;
            // no host backend drives it yet.
            Mechanism::Xp5Runtime(_) => {
                return Err(fail(
                    "X-Processor 5 runtime-install card access is not yet executable",
                ));
            }
        };
        Ok(Self {
            backend,
            usable: true,
        })
    }

    /// A discovery hint only; the descriptor and all pointers are revalidated
    /// in the next transaction. No camera reservation survives close.
    pub fn mailbox_address(&self) -> Option<u32> {
        match &self.backend {
            Backend::Sdk(_) => None,
            Backend::Mailbox(s) => Some(s.location()),
        }
    }

    /// Time spent waiting for the camera to complete owned-helper operations.
    pub fn helper_wait(&self) -> std::time::Duration {
        match &self.backend {
            Backend::Sdk(_) => std::time::Duration::ZERO,
            Backend::Mailbox(s) => s.waited,
        }
    }

    pub async fn execute(&mut self, request: Request) -> Result<Response> {
        validate_request(&request)?;
        require(
            self.usable,
            "Card volume fenced after an uncertain operation",
        )?;

        match &mut self.backend {
            Backend::Sdk(sdk) => {
                let result = sdk.transfer(request).await;
                if result.is_err() {
                    sdk.host.session.forget_proofs();
                }
                if result.is_err() {
                    self.usable = sdk.host.session.state() == SessionState::Ready && sdk.idle();
                    if self.usable
                        && let Err(error) = sdk.close().await
                    {
                        self.usable = false;
                        return Err(error);
                    }
                }
                result
            }
            Backend::Mailbox(service) => {
                let result = service.transfer(request).await;
                if service.host.session.state() == SessionState::Ready {
                    if let Err(error) = service.finish().await {
                        self.usable = false;
                        return Err(error);
                    }
                } else {
                    self.usable = false;
                }
                result
            }
        }
    }

    /// Caller validates readable regions. Only read access is exposed; an
    /// accelerator may borrow and restore its transport publication state.
    pub async fn read_memory(&mut self, address: u32, size: u32) -> Result<Vec<u8>> {
        require(
            self.usable,
            "Card volume fenced after an uncertain operation",
        )?;
        match &mut self.backend {
            Backend::Sdk(sdk) => {
                // The held query slot and the accelerator use the same source pair.
                self.usable = false;
                sdk.release().await?;
                let raw = sdk.host.read(address, size).await;
                sdk.hold().await?;
                self.usable = true;
                raw
            }
            Backend::Mailbox(service) => service.host.read(address, size).await,
        }
    }

    /// Async cleanup must complete before closing the underlying USB session.
    /// An uncertain callback retains its camera allocation and rejects cleanup.
    pub async fn close(mut self) -> Result<()> {
        match &mut self.backend {
            // Also a fenced volume gives back what no call can still be using: above
            // all the query slot. What it keeps, cleanup reports.
            Backend::Sdk(sdk) if sdk.host.session.state() == SessionState::Ready => {
                sdk.cleanup().await
            }
            _ if !self.usable => Err(fail("Card volume fenced; retain its reservation")),
            Backend::Sdk(sdk) => sdk.cleanup().await,
            Backend::Mailbox(service) => service.finish().await,
        }
    }

    pub async fn synchronize(&mut self) -> Result<()> {
        require(self.usable, "Card volume fenced; retain its reservation")?;
        match &mut self.backend {
            Backend::Sdk(sdk) => sdk.close().await,
            Backend::Mailbox(service) => service.finish().await,
        }
    }
}
