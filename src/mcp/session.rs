use crate::{
    live_ink::{ExportStatus, LiveInkBridge},
    native_canvas::{
        SharedGpuCanvas,
        assistant::{Access, Change, Request, Snapshot},
    },
};
use nyatidraw_api::{EditorCommand, LayerId, Revision, UiProjection, WorkspaceProjection};
use std::{
    sync::mpsc::{TryRecvError, sync_channel},
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(90);

pub(super) struct Session {
    endpoint: Option<Endpoint>,
    read_only: bool,
}
pub(super) struct Endpoint {
    ink: LiveInkBridge,
    epoch: u64,
    hidden: Option<Box<SharedGpuCanvas>>,
    pub(super) patterns: nyatidraw_paint_gpu::PatternRenderer,
}

impl Session {
    pub fn headless(read_only: bool) -> Self {
        Self {
            endpoint: None,
            read_only,
        }
    }
    pub fn live(ink: LiveInkBridge, epoch: u64) -> Self {
        Self {
            read_only: false,
            endpoint: Some(Endpoint {
                ink,
                epoch,
                hidden: None,
                patterns: nyatidraw_paint_gpu::PatternRenderer::default(),
            }),
        }
    }
    pub fn read_only(&self) -> bool {
        self.read_only
    }
    pub fn open(&mut self) -> Result<&mut Endpoint, String> {
        if self.endpoint.is_none() {
            self.endpoint = Some(Endpoint::open()?);
        }
        self.endpoint
            .as_mut()
            .ok_or_else(|| "Document unavailable".into())
    }
}

impl Endpoint {
    fn open() -> Result<Self, String> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .map_err(|e| format!("GPU unavailable: {e}"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("NyatiDraw MCP"),
            #[cfg(target_os = "ios")]
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .map_err(|e| format!("GPU unavailable: {e}"))?;
        let ink = LiveInkBridge::with_capacity(64, LayerId(1));
        let mut canvas = Box::new(SharedGpuCanvas::new(ink.clone()));
        canvas.resume(&adapter, &device, &queue);
        canvas.apply_hidden_commands(640, 480, 1.);
        let mut endpoint = Self {
            epoch: ink.project_epoch(),
            ink,
            hidden: Some(canvas),
            patterns: nyatidraw_paint_gpu::PatternRenderer::default(),
        };
        endpoint.wait_ready()?;
        Ok(endpoint)
    }

    fn check(&self) -> Result<(), String> {
        if self.ink.project_epoch() != self.epoch {
            return Err(
                "This session cannot access a different project. Reconnect with the intended file."
                    .into(),
            );
        }
        if self.ink.is_closing() {
            return Err("The editor is closing.".into());
        }
        if self.ink.workspace_failed() {
            return Err("Cannot access the project. Check that the file is valid and no other editor has it open. See desktop diagnostics for details.".into());
        }
        Ok(())
    }

    fn wait<T>(
        &mut self,
        mut result: impl FnMut(&LiveInkBridge) -> Result<Option<T>, String>,
    ) -> Result<T, String> {
        let start = Instant::now();
        loop {
            self.check()?;
            if let Some(value) = result(&self.ink)? {
                return Ok(value);
            }
            if start.elapsed() > TIMEOUT {
                return Err("Editor timed out. Recheck project_info before retrying.".into());
            }
            if let Some(canvas) = &mut self.hidden {
                canvas.apply_hidden_commands(640, 480, 1.);
            }
            if start.elapsed() > Duration::from_millis(1) || self.hidden.is_none() {
                thread::sleep(Duration::from_millis(3));
            }
        }
    }

    pub fn wait_ready(&mut self) -> Result<UiProjection, String> {
        self.wait(|ink| {
            let p = ink.protocol_snapshot().0;
            match &p.workspace {
                WorkspaceProjection::Error { summary }
                | WorkspaceProjection::Recovery { summary } => Err(summary.clone()),
                WorkspaceProjection::Ready if !p.edit.busy => Ok(Some(p)),
                _ => Ok(None),
            }
        })
    }

    fn request<T>(
        &mut self,
        action: impl FnOnce(std::sync::mpsc::SyncSender<Result<T, String>>) -> Access,
    ) -> Result<T, String> {
        self.check()?;
        let (reply, rx) = sync_channel(1);
        self.ink.request_document(Request {
            epoch: self.epoch,
            action: action(reply),
        })?;
        self.wait(|_| match rx.try_recv() {
            Ok(result) => result.map(Some),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                Err("Editor did not receive the document request.".into())
            }
        })
    }

    pub fn inspect(&mut self) -> Result<Snapshot, String> {
        self.wait_ready()?;
        self.request(Access::Inspect)
    }

    pub fn change(&mut self, revision: Revision, change: Change) -> Result<UiProjection, String> {
        self.request(|reply| Access::Write {
            revision,
            change: Box::new(change),
            reply,
        })?;
        self.committed()
    }

    pub fn send(
        &mut self,
        revision: Revision,
        command: EditorCommand,
    ) -> Result<UiProjection, String> {
        self.check()?;
        let id = self
            .ink
            .push_assisted_command(self.epoch, revision, command)
            .map_err(|_| "Editor busy. Retry after reading project_info.")?;
        let receipt = self.wait(|ink| Ok(ink.take_command_receipt(id.0)));
        if receipt.is_err() {
            self.ink.abandon_command_receipt(id.0);
        }
        receipt??;
        self.committed()
    }

    fn committed(&mut self) -> Result<UiProjection, String> {
        let projection = self.wait_ready()?;
        if let Some(message) = &projection.edit.error {
            return Err(message.clone());
        }
        Ok(projection)
    }

    pub fn wait_export(&mut self) -> Result<(), String> {
        self.wait(|ink| match ink.export_status_snapshot() {
            ExportStatus::Current { .. } => Ok(Some(())),
            ExportStatus::Failed { .. } => {
                Err("PNG export failed. Project edits remain saved.".into())
            }
            _ => Ok(None),
        })
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        if let Some(canvas) = &mut self.hidden {
            self.ink.begin_close();
            // Stdio EOF joins the project writer without exporting the paired PNG.
            canvas.suspend();
            if self.ink.workspace_failed() {
                eprintln!("NyatiDraw MCP: check the last save before reopening the project.");
            }
        }
    }
}
