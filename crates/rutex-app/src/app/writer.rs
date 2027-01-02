use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::Duration;

use relm4::ComponentSender;
use relm4::gtk::glib;

use super::helpers::{FileStamp, read_file_stamp};
use super::{App, AppMsg};
use crate::i18n::tr;
use crate::safe_send::SafeSender;
use crate::{file_ops, recovery};

pub(crate) enum WriteRequest {
    Explicit {
        path: PathBuf,
        text: String,
        backup_before_write: bool,
    },
    AutoSave {
        path: PathBuf,
        text: String,
        revision: u64,
    },
    Recovery {
        original_path: Option<PathBuf>,
        text: String,
    },
}

#[derive(Debug)]
pub(crate) enum WriteOutcome {
    Explicit {
        id: u64,
        path: PathBuf,
        result: Result<Option<FileStamp>, String>,
    },
    AutoSave {
        id: u64,
        path: PathBuf,
        revision: u64,
        result: Result<Option<FileStamp>, String>,
    },
    Recovery {
        id: u64,
        success: bool,
    },
}

struct WriteInner {
    jobs: Sender<(u64, WriteRequest)>,
    results: Receiver<WriteOutcome>,
    next_id: u64,
    pending: usize,
    poll_scheduled: bool,
}

pub(crate) struct WriteWorker {
    inner: Rc<RefCell<WriteInner>>,
}

impl WriteWorker {
    pub fn new() -> Self {
        let (job_tx, job_rx) = mpsc::channel::<(u64, WriteRequest)>();
        let (result_tx, result_rx) = mpsc::channel();
        let _ = thread::Builder::new()
            .name("rutex-file-writer".to_string())
            .spawn(move || {
                while let Ok((id, request)) = job_rx.recv() {
                    let outcome = execute_request(id, request);
                    if result_tx.send(outcome).is_err() {
                        break;
                    }
                }
            });
        Self {
            inner: Rc::new(RefCell::new(WriteInner {
                jobs: job_tx,
                results: result_rx,
                next_id: 0,
                pending: 0,
                poll_scheduled: false,
            })),
        }
    }

    pub fn submit(&self, request: WriteRequest) -> Option<u64> {
        let mut inner = self.inner.borrow_mut();
        let id = inner.next_id;
        inner.next_id = inner.next_id.wrapping_add(1);
        if inner.jobs.send((id, request)).is_ok() {
            inner.pending += 1;
            Some(id)
        } else {
            None
        }
    }

    pub fn schedule_poll(&self, sender: ComponentSender<App>) {
        {
            let mut inner = self.inner.borrow_mut();
            if inner.poll_scheduled {
                return;
            }
            inner.poll_scheduled = true;
        }
        let inner = Rc::clone(&self.inner);
        glib::timeout_add_local(Duration::from_millis(8), move || {
            let outcomes = {
                let mut inner = inner.borrow_mut();
                let mut outcomes = Vec::new();
                loop {
                    match inner.results.try_recv() {
                        Ok(outcome) => {
                            inner.pending = inner.pending.saturating_sub(1);
                            outcomes.push(outcome);
                        }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            inner.pending = 0;
                            break;
                        }
                    }
                }
                outcomes
            };
            for outcome in outcomes {
                sender.send_or_ignore(AppMsg::WriteFinished(outcome));
            }
            let more = {
                let inner = inner.borrow();
                inner.pending > 0
            };
            if !more {
                inner.borrow_mut().poll_scheduled = false;
            }
            if more {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
    }
}

fn execute_request(id: u64, request: WriteRequest) -> WriteOutcome {
    match request {
        WriteRequest::Explicit {
            path,
            text,
            backup_before_write,
        } => {
            if backup_before_write && let Err(err) = recovery::backup_before_overwrite(&path) {
                return WriteOutcome::Explicit {
                    id,
                    path,
                    result: Err(format!(
                        "{}: {err}",
                        tr("Could not save recovery snapshot before overwriting")
                    )),
                };
            }
            let result = file_ops::write_text_atomically(&path, &text, None);
            if result.is_ok() {
                recovery::clear_document(Some(&path));
            }
            let result = result
                .map(|()| read_file_stamp(&path))
                .map_err(|err| err.to_string());
            WriteOutcome::Explicit { id, path, result }
        }
        WriteRequest::AutoSave {
            path,
            text,
            revision,
        } => {
            let _ = recovery::write_snapshot_text(&text, Some(&path));
            let result = file_ops::write_text_atomically(&path, &text, None);
            if result.is_ok() {
                recovery::clear_document(Some(&path));
            }
            let result = result
                .map(|()| read_file_stamp(&path))
                .map_err(|err| err.to_string());
            WriteOutcome::AutoSave {
                id,
                path,
                revision,
                result,
            }
        }
        WriteRequest::Recovery {
            original_path,
            text,
        } => {
            let success = recovery::write_snapshot_text(&text, original_path.as_deref());
            WriteOutcome::Recovery { id, success }
        }
    }
}
