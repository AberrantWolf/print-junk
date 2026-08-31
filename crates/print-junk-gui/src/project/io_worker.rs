//! One bounded native archive worker. Saves are FIFO and are never coalesced.
use std::{path::PathBuf, sync::mpsc};

use pdf_async_runtime::{CommandSender, JobContext};

use pj_project::{AppProject, ProjectSummary};

pub enum Operation {
    Save(Box<AppProject>),
    Open,
}

pub struct Request {
    pub context: JobContext,
    pub path: PathBuf,
    pub operation: Operation,
}

pub enum Outcome {
    Saved(ProjectSummary),
    Opened(Box<AppProject>),
    Failed(String),
    Superseded,
}

pub struct Completion {
    pub context: JobContext,
    pub path: PathBuf,
    pub outcome: Outcome,
}

pub struct ProjectIo {
    pub sender: mpsc::Sender<Request>,
    pub receiver: mpsc::Receiver<Completion>,
}

impl ProjectIo {
    pub fn start(repaint: eframe::egui::Context, coordinator: CommandSender) -> Self {
        let (sender, requests) = mpsc::channel::<Request>();
        let (results, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(request) = requests.recv() {
                let outcome = if matches!(request.operation, Operation::Open)
                    && !coordinator.accepts(request.context)
                {
                    Outcome::Superseded
                } else {
                    match request.operation {
                        Operation::Save(project) => {
                            match pj_project::write_file(&request.path, &project.as_project_ref()) {
                                Ok(()) => Outcome::Saved(project.summary),
                                Err(error) => Outcome::Failed(format!(
                                    "Could not save {}: {error}",
                                    request.path.display()
                                )),
                            }
                        }
                        Operation::Open => match pj_project::read_file(&request.path) {
                            Ok(project) => Outcome::Opened(Box::new(project)),
                            Err(error) => Outcome::Failed(format!(
                                "Could not open {}: {error}",
                                request.path.display()
                            )),
                        },
                    }
                };
                if results
                    .send(Completion {
                        context: request.context,
                        path: request.path,
                        outcome,
                    })
                    .is_err()
                {
                    break;
                }
                repaint.request_repaint();
            }
        });
        Self { sender, receiver }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdf_async_runtime::{DestinationId, RequestLane};

    #[test]
    fn superseded_open_still_completes_and_does_not_read_its_path() {
        let (coordinator, _) = pdf_async_runtime::command_channel();
        let old = coordinator.begin_job(DestinationId::Project, RequestLane::Import, Some(1));
        coordinator.begin_job(DestinationId::Project, RequestLane::Import, Some(2));
        let worker = ProjectIo::start(eframe::egui::Context::default(), coordinator);
        worker
            .sender
            .send(Request {
                context: old,
                path: "/missing/project-must-not-be-read.pjproj".into(),
                operation: Operation::Open,
            })
            .unwrap();
        let completion = worker
            .receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(completion.context, old);
        assert!(matches!(completion.outcome, Outcome::Superseded));
    }
}
