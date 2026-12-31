//! Ownership adapters for optional card file capabilities. Operations run in Rust.
use super::*;
use fujimod_camera_mount::harness::MountHarness;
use fujimod_catalog::ReferenceCatalog;
use fujimod_catalog_bulk::Upload;
use fujimod_workflows::transport::Transport;
use std::{collections::BTreeMap, sync::OnceLock};
use usb::operations::card::{self, FirmwareCard, Request, Response};

fn profile(raw: &str) -> PyResult<FirmwareCard> {
    serde_json::from_str(raw).map_err(|e| PyValueError::new_err(e.to_string()))
}

/// The catalog's bulk upload facts of a firmware; `None` writes with memory commands.
fn upload(firmware_id: &str) -> PyResult<Option<&'static Upload>> {
    static UPLOADS: OnceLock<Result<BTreeMap<String, Upload>, String>> = OnceLock::new();
    UPLOADS
        .get_or_init(|| {
            Ok(ReferenceCatalog::bundled()?
                .bulk_profiles()
                .filter_map(|bulk| Some((bulk.firmware_id.clone(), bulk.upload.clone()?)))
                .collect())
        })
        .as_ref()
        .map(|uploads| uploads.get(firmware_id))
        .map_err(|error| PyRuntimeError::new_err(error.clone()))
}
impl AsyncSession {
    async fn card(&self, capability: String, request: Request) -> PyResult<Response> {
        let capability = profile(&capability)?;
        let upload = upload(&capability.firmware_id)?;
        let limits = self.limits.memory;
        let (response, receipt) = self
            .with(move |session| {
                Box::pin(async move {
                    let mut transport = Transport::new(None, limits, session, upload);
                    card::execute_with_receipt(
                        session,
                        limits,
                        &capability,
                        Some(&mut transport),
                        request,
                    )
                    .await
                })
            })
            .await?;
        *lock(&self.card_receipt)? = Some(
            serde_json::to_string(&receipt).map_err(|e| PyRuntimeError::new_err(e.to_string()))?,
        );
        Ok(response)
    }

    async fn mount(&self, request: Request) -> PyResult<Response> {
        let slot = self.mount.clone();
        let limits = self.limits.memory;
        self.with(move |session| {
            Box::pin(async move {
                let mut helper = slot
                    .lock()
                    .map_err(|_| usb::Error::Card("Mount helper state is poisoned".into()))?
                    .take()
                    .ok_or_else(|| usb::Error::Card("Mount helper is not installed".into()))?;
                let result = helper.execute(session, limits, request).await;
                *slot
                    .lock()
                    .map_err(|_| usb::Error::Card("Mount helper state is poisoned".into()))? =
                    Some(helper);
                result
            })
        })
        .await
    }
}
#[pymethods]
impl AsyncSession {
    /// List matching files on SD0 with the selected firmware capability.
    async fn card_list(&self, capability: String, pattern: String) -> PyResult<String> {
        match self.card(capability, Request::List { pattern }).await? {
            Response::Entries(entries) => {
                serde_json::to_string(&entries).map_err(|e| PyRuntimeError::new_err(e.to_string()))
            }
            _ => unreachable!("list response"),
        }
    }
    /// List files and subfolders of one folder (`A:\\` or `A:\\DIR`) as JSON entries with `directory` and
    /// `read_only` flags, with the same stock card capability as `card_list`.
    async fn card_directory(&self, capability: String, path: String) -> PyResult<String> {
        match self
            .card(capability, Request::ReadDirectory { path })
            .await?
        {
            Response::Directory(entries) => {
                serde_json::to_string(&entries).map_err(|e| PyRuntimeError::new_err(e.to_string()))
            }
            _ => unreachable!("directory response"),
        }
    }
    /// Read through EOF, refusing files above the explicit limit. With `expected_bytes`
    /// (1..=max_bytes) the read stops after exactly that many bytes without the
    /// end-of-file probe, and fewer bytes arriving is an error.
    #[pyo3(signature = (capability, path, max_bytes, expected_bytes=None))]
    async fn card_read(
        &self,
        capability: String,
        path: String,
        max_bytes: u32,
        expected_bytes: Option<u32>,
    ) -> PyResult<Py<PyBytes>> {
        match self
            .card(
                capability,
                Request::Read {
                    path,
                    max_bytes,
                    expected_bytes,
                },
            )
            .await?
        {
            Response::Bytes(data) => Ok(bytes(data)),
            _ => unreachable!("read response"),
        }
    }
    /// Write a file through the selected backend, then close it.
    async fn card_write(&self, capability: String, path: String, data: Vec<u8>) -> PyResult<()> {
        self.card(capability, Request::Write { path, data }).await?;
        Ok(())
    }
    /// Read many small files (path, most bytes) in one operation, with as few transfers
    /// as they fit. Returns per file its bytes, or None and why there are none.
    async fn card_read_many(
        &self,
        capability: String,
        files: Vec<(String, u32)>,
    ) -> PyResult<Vec<(Option<Py<PyBytes>>, String)>> {
        match self.card(capability, Request::ReadMany { files }).await? {
            Response::Files(files) => Ok(files
                .into_iter()
                .map(|file| match file {
                    card::BatchFile::Bytes(data) => (Some(bytes(data)), String::new()),
                    card::BatchFile::NotOpened(status) => {
                        (None, format!("Card open failed: {status:#x}"))
                    }
                    card::BatchFile::NotRead(status) => {
                        (None, format!("SDK read failed: {status:#x}"))
                    }
                    card::BatchFile::TooLarge => (None, "File exceeds requested limit".into()),
                })
                .collect()),
            _ => unreachable!("group read response"),
        }
    }
    /// Write many small files (path, bytes) in one operation. Each is read back from the
    /// card and compared; any failure stops the group.
    async fn card_write_many(
        &self,
        capability: String,
        files: Vec<(String, Vec<u8>)>,
    ) -> PyResult<()> {
        self.card(capability, Request::WriteMany { files }).await?;
        Ok(())
    }
    async fn card_delete(&self, capability: String, path: String) -> PyResult<()> {
        self.card(capability, Request::Delete { path }).await?;
        Ok(())
    }
    /// Delete single files by exact name in one operation. Returns how many of them, from
    /// the first on, are off the card, and why the camera refused the next one.
    async fn card_delete_many(
        &self,
        capability: String,
        paths: Vec<String>,
    ) -> PyResult<(usize, String)> {
        match self.card(capability, Request::DeleteMany { paths }).await? {
            Response::Deleted { gone, refused } => Ok((
                gone,
                refused
                    .map(|status| format!("Card unlink failed: {status:#x}"))
                    .unwrap_or_default(),
            )),
            _ => unreachable!("group delete response"),
        }
    }
    /// What the last completed card operation of this session did, as JSON: the buffer it
    /// used, its counts, and its times.
    #[getter]
    fn card_receipt(&self) -> PyResult<Option<String>> {
        Ok(lock(&self.card_receipt)?.clone())
    }

    /// Allocate and load the mounted firmware's owned file helper.
    #[pyo3(signature = (capability, bulk=None))]
    async fn mount_install(&self, capability: String, bulk: Option<String>) -> PyResult<()> {
        let capability = profile(&capability)?;
        let bulk = match bulk {
            Some(raw) => serde_json::from_str(&raw)
                .map_err(|error| PyValueError::new_err(error.to_string()))?,
            None => ReferenceCatalog::bundled()
                .map_err(PyRuntimeError::new_err)?
                .resolve_firmware(&capability.firmware_id)
                .map_err(PyRuntimeError::new_err)?
                .bulk
                .ok_or_else(|| PyRuntimeError::new_err("Selected firmware has no bulk profile"))?,
        };
        let slot = self.mount.clone();
        let limits = self.limits.memory;
        self.with(move |session| {
            Box::pin(async move {
                let installed = slot
                    .lock()
                    .map_err(|_| usb::Error::Card("Mount helper state is poisoned".into()))?
                    .is_some();
                if installed {
                    return Err(usb::Error::Card("Mount helper is already installed".into()));
                }
                let helper = MountHarness::install(session, limits, &bulk, &capability).await?;
                *slot
                    .lock()
                    .map_err(|_| usb::Error::Card("Mount helper state is poisoned".into()))? =
                    Some(helper);
                Ok(())
            })
        })
        .await
    }

    async fn mount_list(&self, path: String) -> PyResult<String> {
        match self.mount(Request::ReadDirectory { path }).await? {
            Response::Directory(entries) => {
                serde_json::to_string(&entries).map_err(|e| PyRuntimeError::new_err(e.to_string()))
            }
            _ => unreachable!("directory response"),
        }
    }

    async fn mount_read(&self, path: String, offset: u32, size: u32) -> PyResult<Py<PyBytes>> {
        match self.mount(Request::ReadAt { path, offset, size }).await? {
            Response::Bytes(data) => Ok(bytes(data)),
            _ => unreachable!("read response"),
        }
    }

    async fn mount_write_at(&self, path: String, offset: u32, data: Vec<u8>) -> PyResult<()> {
        self.mount(Request::WriteAt { path, offset, data }).await?;
        Ok(())
    }

    async fn mount_create(&self, path: String) -> PyResult<()> {
        self.mount(Request::Create { path }).await?;
        Ok(())
    }

    async fn mount_shrink(&self, path: String, size: u32) -> PyResult<()> {
        self.mount(Request::Shrink { path, size }).await?;
        Ok(())
    }

    async fn mount_delete(&self, path: String) -> PyResult<()> {
        self.mount(Request::Delete { path }).await?;
        Ok(())
    }

    async fn mount_unload(&self) -> PyResult<()> {
        let slot = self.mount.clone();
        let limits = self.limits.memory;
        self.with(move |session| {
            Box::pin(async move {
                let helper = slot
                    .lock()
                    .map_err(|_| usb::Error::Card("Mount helper state is poisoned".into()))?
                    .take();
                match helper {
                    Some(helper) => helper.unload(session, limits).await,
                    None => Ok(()),
                }
            })
        })
        .await
    }
}
