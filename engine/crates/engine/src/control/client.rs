// SPDX-License-Identifier: GPL-3.0-or-later

//! Client messages: which doc (or the app) each is for, the app-scope ones, and a doc's
//! transport, command, undo/redo and request handling.

use std::path::PathBuf;

use openlab_core::protocol::{
    ClientMessage, DocSeq, ErrorCode, HotkeyPhase, MAX_COALESCE_KEY, NetworkOutputOverrides,
    OkBody, Outcome, PatchMappingEntry, Request, RequestId, ResultData, ServerMessage,
    TransportAction, WireResolution,
};
use openlab_core::{Editor, Footprint};

use super::docs::DocSource;
use crate::osc::{INPUT_OFF, OverrideSwitch};

/// The `osc` answer.
fn osc_result(
    id: openlab_core::protocol::RequestId,
    state: crate::net::OscState,
    text: Option<openlab_core::protocol::OscTextState>,
) -> ServerMessage {
    ServerMessage::Result {
        id,
        outcome: Outcome::Ok(OkBody {
            revision: None,
            data: Some(ResultData::Osc {
                port: state.port,
                open: state.open,
                error: state.error,
                text,
            }),
        }),
    }
}
use super::ahead::{CALLED_OFF, CalledOff, NOT_ALLOWED, called_off};
use super::hush::stops_all;
use super::inbox::reply;
use super::voices::Until;
use super::watch::WatchAnswer;
use super::{Control, DocCx, DocId, Flow, Inbox, ReplyTx, fail, failed, ok, refused};

/// The answer to a collaboration request this engine has nothing behind.
const NO_SHARING: &str = "this engine cannot share a show with other computers yet";

impl Control {
    /// Handles one inbox message. A connection's message goes to the doc it is bound to, or is
    /// one of the app-scope messages ([`Self::app_scope`]); `Inbox::Client` (tests, the offline
    /// driver) addresses the first open doc. A worker's answer goes to the doc it was for, and one for
    /// a doc closed since is dropped.
    pub fn handle(&mut self, msg: Inbox) -> Flow {
        let began = match msg {
            Inbox::Guest(_) => None,
            _ => self.eng.guests.now(),
        };
        let flow = self.carry_out(msg);
        self.eng.guests.others_took(began);
        flow
    }

    fn carry_out(&mut self, msg: Inbox) -> Flow {
        #[cfg(feature = "test-support")]
        let Some(msg) = self.hold_while_stepped(msg) else {
            return Flow::Continue;
        };
        match msg {
            Inbox::Client { message, reply: to } => {
                let first = self.docs.first().map(|d| d.id);
                return self.client(Addr::Doc(first), message, &to);
            }
            Inbox::OscHere {
                id,
                here,
                input,
                reply: to,
                ..
            } if self.is_switched_off(input) && !here.only_stops() => {
                fail(&to, id, ErrorCode::CommandRefused, INPUT_OFF);
            }
            Inbox::OscHere {
                doc,
                id,
                here,
                source,
                answer,
                reply: to,
                ..
            } if here.word().is_some() => self.osc_word(doc, id, &here, &source, &answer, &to),
            Inbox::OscHere {
                doc,
                id,
                here,
                source,
                answer,
                reply: to,
                ..
            } => match self.cx_of(doc) {
                Some(mut cx) => {
                    cx.eng.by_console = true;
                    cx.osc_here(id, *here, source, &answer, &to);
                    cx.eng.by_console = false;
                }
                None => fail(&to, id, ErrorCode::NoWorkspace, "it is not open"),
            },
            // Heard as it arrives (`line_up`).
            Inbox::OscHush { .. } => {}
            Inbox::OscHushOver { doc, id } => self.cover_ends(doc, Until::Osc(id)),
            Inbox::Override {
                id,
                switch,
                enabled,
                reply: to,
            } => {
                self.set_override(switch, enabled);
                reply(&to, ok(id, None));
            }
            Inbox::Conn {
                doc,
                message,
                timing,
                reply: to,
            } => {
                let from = doc.map_or(Addr::App, |doc| Addr::Doc(Some(doc)));
                if let Some(message) = self.in_time(doc, message, timing, &to) {
                    return self.client(from, message, &to);
                }
            }
            Inbox::Probe(doc, answer) => {
                if let Some(mut cx) = self.cx_of(doc) {
                    cx.probe_answer(answer);
                }
            }
            Inbox::Device(key, answer) => self.device_answer(key, answer),
            Inbox::Net(doc, answer) => {
                if let Some(mut cx) = self.cx_of(doc) {
                    cx.net_answer(answer);
                }
            }
            Inbox::Waveform {
                doc,
                ticket,
                result,
            } => {
                self.eng.waveform_reader.finished(ticket);
                if let Some(d) = self.docs.iter_mut().find(|d| d.id == doc) {
                    d.waveforms.answer(ticket, result);
                }
            }
            Inbox::WaveformPartial {
                doc,
                ticket,
                partial,
            } => {
                if let Some(d) = self.docs.iter_mut().find(|d| d.id == doc) {
                    d.waveforms.partial(ticket, &partial);
                }
            }
            Inbox::Chain { doc, ticket, chain } => {
                self.eng.chains.answered();
                if let Some(mut cx) = self.cx_of(doc) {
                    cx.chain_built(ticket, chain);
                }
            }
            Inbox::Doc(answer) => self.doc_answer(answer),
            Inbox::Copy(answer) => self.copy_answer(answer),
            Inbox::Template(answer) => self.template_answer(answer),
            Inbox::Watch(WatchAnswer::Batch(batch)) => self.eng.watch_batches.push(batch),
            Inbox::Watch(WatchAnswer::BucketAnswered { bucket, healthy }) => {
                self.eng.watch.watch_mut().answered(&bucket, healthy);
            }
            Inbox::Log { level, message } => self.eng.log(level, message),
            Inbox::Trigger { source, detail } => self.eng.observe_trigger(source, detail),
            Inbox::OscReceived {
                source,
                messages,
                more,
                ticket,
            } => {
                // The OSC task's copy of the setting may be a moment old: a tick just turned
                // off stops the records here.
                if self.docs.iter().any(|d| d.model.ws().settings.log_osc_in) {
                    self.eng.observe_osc_received(source, messages, more);
                }
                drop(ticket);
            }
            Inbox::OscCaptured {
                doc,
                capture,
                address,
            } => {
                if let Some(mut cx) = self.cx_of(doc) {
                    cx.osc_captured(capture, address);
                }
            }
            Inbox::Midi(news) => self.midi_news(news),
            Inbox::Input(answer) => self.input_answer(answer),
            Inbox::Stage(event) => self.stage_event(event),
            Inbox::AuditionStage(started, event) => self.audition_stage_event(started, event),
            Inbox::AppConnected { pid } => self.eng.set_app(true, pid),
            Inbox::AppsGone => {
                self.close_monitors();
                self.close_audition_windows();
                // No app is left to take a question down: the stage covers its display again.
                if self.eng.stages.stand_back {
                    self.eng.set_stand_back(false, None);
                }
                self.eng.set_app(false, None);
            }
            Inbox::Guest(mail) => self.guest_mail(mail),
            Inbox::Hosts(mail) => self.host_mail(mail),
            Inbox::BesideRemote { message, reply: to } => {
                return self.beside_a_remote_show(message, &to);
            }
            Inbox::Osc {
                doc,
                message,
                input,
                judged,
                reply: to,
            } => {
                if self.is_switched_off(input)
                    && let Some(id) = held_back(&message)
                {
                    fail(&to, id, ErrorCode::CommandRefused, INPUT_OFF);
                    return Flow::Continue;
                }
                if let ClientMessage::Transport { id, .. } = &message
                    && !self.osc_may_stop(doc, judged.as_deref())
                {
                    fail(&to, *id, ErrorCode::CommandRefused, NOT_ALLOWED);
                    return Flow::Continue;
                }
                self.eng.by_console = true;
                let flow = self.client(Addr::Doc(Some(doc)), message, &to);
                self.eng.by_console = false;
                return flow;
            }
            Inbox::Shutdown => return Flow::Shutdown,
        }
        Flow::Continue
    }

    /// A client message for doc `doc` (what a connection bound to it sends). An unknown
    /// or closed doc answers `no_workspace`.
    pub fn handle_doc(&mut self, doc: DocId, message: ClientMessage, to: &ReplyTx) -> Flow {
        self.client(Addr::Doc(Some(doc)), message, to)
    }

    /// A client message: app-scope ones first, whoever sends them; the rest act on the doc the
    /// sender is bound to.
    pub(super) fn client(&mut self, from: Addr, message: ClientMessage, to: &ReplyTx) -> Flow {
        if matches!(message, ClientMessage::Goodbye { shutdown: true }) {
            self.eng.quitting = true;
        }
        let message = match self.app_scope(from, message, to) {
            Ok(flow) => return flow,
            Err(message) => message,
        };
        if let Addr::Doc(Some(doc)) = from
            && matches!(
                message,
                ClientMessage::Command { .. }
                    | ClientMessage::Undo { .. }
                    | ClientMessage::Redo { .. }
                    | ClientMessage::Request {
                        request: Request::SetShowMode { on: true }
                            | Request::Save
                            | Request::SaveAs { .. }
                            | Request::Relink { .. },
                        ..
                    }
            )
        {
            // A copy still pointing cues at their copies finishes first: it is one undo step,
            // and the show is never left half retargeted. A Save As elsewhere moves the folder
            // the queued parts' stored forms were worked out against, and a relink edits cues'
            // files, so both wait for the parts.
            self.flush_retargets(doc);
        }
        match from {
            Addr::Doc(Some(doc)) => match message {
                // Saves look at the other docs' show files: the engine's, not the doc's.
                ClientMessage::Request {
                    id,
                    request: request @ (Request::Save | Request::SaveAs { .. }),
                } if self.cx_of(doc).is_some() => self.save(doc, id, request, to),
                // Templates are the engine's: the workspace is only copied.
                ClientMessage::Request {
                    id,
                    request: Request::SaveTemplate { name, replace },
                } if self.cx_of(doc).is_some() => {
                    self.save_template(doc, &name, replace, id, to);
                    Flow::Continue
                }
                // The folder walk is the document worker's, not the doc's.
                ClientMessage::Request {
                    id,
                    request: Request::Relink { folder, preview },
                } if self.cx_of(doc).is_some() => {
                    self.relink(doc, id, folder, preview, to);
                    Flow::Continue
                }
                // One copy runs engine-wide.
                ClientMessage::Request {
                    id,
                    request: Request::CopyMedia,
                } => {
                    self.copy_media(doc, id, to);
                    Flow::Continue
                }
                // The mapping is the machine's: every doc resolves its patches again.
                ClientMessage::Request {
                    id,
                    request: Request::SetPatchMapping { patch, mapping },
                } if self.cx_of(doc).is_some() => {
                    self.set_patch_mapping(doc, id, patch, mapping, true, to)
                }
                ClientMessage::Request {
                    id,
                    request: Request::StorePatchMapping { patch, mapping },
                } if self.cx_of(doc).is_some() => {
                    self.set_patch_mapping(doc, id, patch, Some(mapping), false, to)
                }
                // Routes' displays are the machine's and the stage host the engine's.
                ClientMessage::Request {
                    id,
                    request: Request::ListRouteDisplays,
                } => {
                    self.list_route_displays(doc, id, to);
                    Flow::Continue
                }
                ClientMessage::Request {
                    id,
                    request:
                        Request::SetRouteDisplay {
                            route,
                            display,
                            partial,
                        },
                } => {
                    self.set_route_display(doc, id, route, display, partial, to);
                    Flow::Continue
                }
                ClientMessage::Request {
                    id,
                    request: Request::StoreRouteDisplay { route, choice },
                } => {
                    self.store_route_display(doc, id, route, choice, to);
                    Flow::Continue
                }
                ClientMessage::Request {
                    id,
                    request: Request::SetStageMonitor { stage, open },
                } => {
                    self.set_stage_monitor(doc, id, stage, open, to);
                    Flow::Continue
                }
                ClientMessage::Request {
                    id,
                    request: Request::SetRouteGuides { routes, show },
                } => {
                    self.set_route_guides(doc, id, &routes, show, to);
                    Flow::Continue
                }
                ClientMessage::Request {
                    id,
                    request:
                        Request::SetRegionGrids {
                            stage,
                            regions,
                            show,
                        },
                } => {
                    self.set_region_grids(doc, id, stage, &regions, show, to);
                    Flow::Continue
                }
                ClientMessage::Request {
                    id,
                    request: Request::SetGridShade { stage, shade },
                } => {
                    self.set_grid_shade(doc, id, stage, shade, to);
                    Flow::Continue
                }
                ClientMessage::Request {
                    id,
                    request: Request::SetGridBlends { stage, blends },
                } => {
                    self.set_grid_blends(doc, id, stage, blends, to);
                    Flow::Continue
                }
                ClientMessage::Request {
                    id,
                    request: Request::OscState,
                } => {
                    let state = self.workspace_osc_state(doc);
                    reply(
                        to,
                        match state {
                            Some((state, text)) => osc_result(id, state, text),
                            None => failed(
                                id,
                                openlab_core::protocol::ErrorBody::new(
                                    ErrorCode::Unsupported,
                                    "OSC is not running",
                                ),
                            ),
                        },
                    );
                    Flow::Continue
                }
                #[cfg(feature = "test-support")]
                ClientMessage::Request {
                    id,
                    request:
                        Request::MonitorProbe {
                            stage,
                            width,
                            height,
                            points,
                        },
                } => {
                    self.monitor_probe(doc, id, stage, (width, height), points, to);
                    Flow::Continue
                }
                #[cfg(feature = "test-support")]
                ClientMessage::Request {
                    id,
                    request: Request::StageTestCard { stage, frame },
                } => {
                    self.stage_test_request(doc, id, stage, None, frame, to);
                    Flow::Continue
                }
                #[cfg(feature = "test-support")]
                ClientMessage::Request {
                    id,
                    request: Request::StageProbe { stage, points },
                } => {
                    self.stage_test_request(doc, id, stage, Some(points), 0, to);
                    Flow::Continue
                }
                // A snapshot (the one a connection gets when it binds, too) is followed by the
                // doc's video outputs, which are the engine's and not in the snapshot. They go
                // out as a broadcast, never as a reply: a connection writes broadcasts ahead of
                // replies, so a reply could land after a newer push. And at once, not at the
                // next tick: a message taken in the same wake (the client's first GO) would
                // otherwise put its broadcasts first, and where the push lands would depend on
                // how quickly the client spoke.
                ClientMessage::Request {
                    request: Request::Snapshot,
                    ..
                } if self.cx_of(doc).is_some() => {
                    let flow = match self.cx_of(doc) {
                        Some(mut cx) => cx.client(None, message, to),
                        None => no_doc(message, to),
                    };
                    self.push_doc_video_outputs(doc);
                    self.selections_again(doc);
                    flow
                }
                message => match self.cx_of(doc) {
                    Some(mut cx) => cx.client(None, message, to),
                    None => no_doc(message, to),
                },
            },
            Addr::Doc(None) => no_doc(message, to),
            Addr::App => match message {
                // The one transport an app connection may send: Esc, which is app-scope.
                ClientMessage::Transport {
                    id,
                    action: TransportAction::Panic { over },
                } => {
                    self.panic_all_over(over);
                    reply(to, self.acted(id));
                    Flow::Continue
                }
                // The app connection's "snapshot" is the workspace list.
                ClientMessage::Request {
                    id,
                    request: Request::Snapshot,
                } => {
                    reply(
                        to,
                        ServerMessage::Workspaces {
                            workspaces: self.workspace_list(),
                        },
                    );
                    reply(to, ok(id, None));
                    Flow::Continue
                }
                message => no_doc(message, to),
            },
        }
    }

    /// Carries out an app-scope message (on any connection, whether or not a
    /// doc is open): opening a workspace, the recovery scan, closing one by id, the Esc panic
    /// and hotkeys of every doc, the PB-10 override, the device list and the show log. Any
    /// other message is handed back.
    fn app_scope(
        &mut self,
        from: Addr,
        message: ClientMessage,
        to: &ReplyTx,
    ) -> Result<Flow, ClientMessage> {
        match message {
            ClientMessage::Request { id, request } => match request {
                Request::SetOutputOverrides {
                    network_disabled,
                    network,
                    timecode_disabled,
                    midi,
                } => {
                    let now = self.eng.network_output();
                    (self.eng).set_network_output(now.asked(network_disabled, network));
                    self.eng.set_timecode_disabled(timecode_disabled);
                    self.eng.set_midi_overrides(midi);
                    self.publish_overrides();
                    reply(to, ok(id, None));
                }
                Request::SetTimecodeInputOverride { disabled } => {
                    self.set_timecode_input_disabled(disabled);
                    self.publish_overrides();
                    reply(to, ok(id, None));
                }
                Request::SetNetworkInputOverrides {
                    external_disabled,
                    local_disabled,
                } => {
                    self.set_network_input_disabled(external_disabled, local_disabled);
                    self.publish_overrides();
                    reply(to, ok(id, None));
                }
                Request::New {} => self.open_doc(DocSource::New, id, to),
                Request::NewFromTemplate { name } => match name {
                    Some(name) => {
                        if let Some(name) = Self::template_name(&name, id, to) {
                            self.open_doc(DocSource::Template(Some(name)), id, to);
                        }
                    }
                    None => self.open_doc(DocSource::Template(None), id, to),
                },
                Request::ListTemplates => self.list_template_request(id, to),
                Request::RenameTemplate { name, new_name } => {
                    self.rename_template_request(&name, &new_name, id, to);
                }
                Request::DeleteTemplate { name } => self.delete_template(&name, id, to),
                Request::SetDefaultTemplate { name } => {
                    self.set_default_template(name.as_deref(), id, to);
                }
                Request::Open {
                    path,
                    recovery,
                    standby,
                } => self.open_doc(
                    DocSource::Open {
                        path: PathBuf::from(path),
                        recovery,
                        standby: standby.map(|s| *s),
                    },
                    id,
                    to,
                ),
                Request::OpenRecovery {
                    workspace_id,
                    path_hash,
                    modified_ms,
                    standby,
                } => self.open_doc(
                    DocSource::Recovery {
                        workspace_id,
                        path_hash,
                        modified_ms,
                        standby: standby.map(|s| *s),
                    },
                    id,
                    to,
                ),
                Request::ScanRecovery => self.scan_recovery(id, to),
                Request::InspectQlab { path } => self.inspect_qlab(PathBuf::from(path), id, to),
                Request::ImportQlab {
                    path,
                    cues,
                    other_cues,
                    audio_patches,
                    video_outputs,
                } => self.open_doc(
                    DocSource::Qlab {
                        path: PathBuf::from(path),
                        choices: Box::new(super::qlab::QlabChoices {
                            cues,
                            other_cues,
                            audio_patches,
                            video_outputs,
                        }),
                    },
                    id,
                    to,
                ),
                Request::DiscardRecovery {
                    workspace_id,
                    path_hash,
                    modified_ms,
                } => self.discard_recovery(workspace_id, path_hash, modified_ms, id, to),
                Request::ListDisplays => self.list_displays(id, to),
                Request::SetStandBack { on } => self.eng.set_stand_back(on, Some((id, to.clone()))),
                Request::ListMidiDevices => reply(
                    to,
                    ServerMessage::Result {
                        id,
                        outcome: Outcome::Ok(OkBody {
                            revision: None,
                            data: Some(ResultData::MidiDevices {
                                inputs: self.eng.midi.inputs().to_vec(),
                                outputs: self.eng.midi.outputs().to_vec(),
                            }),
                        }),
                    },
                ),
                Request::ListInputDevices => {
                    let (devices, access) = self.eng.inputs.listed_entries();
                    reply(
                        to,
                        ServerMessage::Result {
                            id,
                            outcome: Outcome::Ok(OkBody {
                                revision: None,
                                data: Some(ResultData::InputDevices { devices, access }),
                            }),
                        },
                    );
                }
                Request::ListDevices => reply(
                    to,
                    ServerMessage::Result {
                        id,
                        outcome: Outcome::Ok(OkBody {
                            revision: None,
                            data: Some(ResultData::Devices {
                                devices: self.eng.device_list(),
                                selected: self.eng.config.machine.output_device.clone(),
                            }),
                        }),
                    },
                ),
                Request::SetOutputDevice { device } => {
                    let outcome = self.eng.set_output_device(device);
                    reply(
                        to,
                        match outcome {
                            Ok(()) => ok(id, None),
                            Err(error) => failed(id, error),
                        },
                    );
                }
                Request::Preferences => reply(
                    to,
                    ServerMessage::Result {
                        id,
                        outcome: Outcome::Ok(OkBody {
                            revision: None,
                            data: Some(self.eng.preferences()),
                        }),
                    },
                ),
                Request::SetPreferences {
                    autosave_interval,
                    log_level,
                    duplicate_osc_ms,
                } => {
                    let outcome =
                        self.eng
                            .set_preferences(autosave_interval, log_level, duplicate_osc_ms);
                    reply(
                        to,
                        match outcome {
                            Ok(data) => ServerMessage::Result {
                                id,
                                outcome: Outcome::Ok(OkBody {
                                    revision: None,
                                    data: Some(data),
                                }),
                            },
                            Err(error) => failed(id, error),
                        },
                    );
                }
                Request::SetBufferSize { device, frames } => {
                    let outcome = self.set_buffer_size(&device, frames);
                    reply(
                        to,
                        match outcome {
                            Ok(()) => ok(id, None),
                            Err(error) => failed(id, error),
                        },
                    );
                }
                Request::LogTail { max } => {
                    let (entries, dropped, seq) = self.eng.log_tail(max);
                    reply(
                        to,
                        ServerMessage::Result {
                            id,
                            outcome: Outcome::Ok(OkBody {
                                revision: None,
                                data: Some(ResultData::LogTail {
                                    entries,
                                    dropped,
                                    seq,
                                }),
                            }),
                        },
                    );
                }
                // An engine that takes no guests, or joins no shows, has nothing behind these.
                request @ (Request::Collaboration
                | Request::SetSharing { .. }
                | Request::SetGuestRights { .. }
                | Request::ForgetGuest { .. }
                | Request::SetAskFirst { .. }
                | Request::SetSelection { .. }
                | Request::AnswerGuest { .. }) => {
                    let doc = match from {
                        Addr::Doc(doc) => doc,
                        Addr::App => None,
                    };
                    if let Some(flow) = self.collaboration_request(doc, id, &request, to) {
                        return Ok(flow);
                    }
                    fail(to, id, ErrorCode::Unsupported, NO_SHARING);
                }
                // The network layer takes it on a connection to another computer's show.
                Request::SetRemoteRights { .. } => {
                    let why = "this show is not another computer's";
                    fail(to, id, ErrorCode::BadRequest, why);
                }
                // The network layer takes `join_show` and `cancel_join` if this engine joins shows.
                request @ (Request::JoinShow { .. }
                | Request::CancelJoin { .. }
                | Request::ListHosts
                | Request::ForgetHost { .. }
                | Request::FindShows { .. }) => {
                    if !self.hosts_request(id, &request, to) {
                        fail(to, id, ErrorCode::Unsupported, NO_SHARING);
                    }
                }
                #[cfg(feature = "test-support")]
                Request::Advance { frames } => return Ok(self.advance(id, frames, to)),
                #[cfg(feature = "test-support")]
                Request::LoseDevice { device } => {
                    return Ok(self.lose_device(id, device.as_deref(), to));
                }
                #[cfg(feature = "test-support")]
                Request::RestoreDevice { device } => {
                    return Ok(self.restore_device(id, device.as_deref(), to));
                }
                #[cfg(feature = "test-support")]
                Request::DropOut { device, count } => {
                    return Ok(self.drop_out(id, device.as_deref(), count, to));
                }
                #[cfg(feature = "test-support")]
                Request::SetDefaultDevice { device } => {
                    return Ok(self.set_default_device(id, &device, to));
                }
                #[cfg(feature = "test-support")]
                Request::MidiPlug { name, output } => {
                    return Ok(self.midi_plug(id, &name, output, to));
                }
                #[cfg(feature = "test-support")]
                Request::MidiUnplug { name } => return Ok(self.midi_unplug(id, &name, to)),
                #[cfg(feature = "test-support")]
                Request::MidiPlay { device, bytes } => {
                    return Ok(self.midi_play(id, &device, &bytes, to));
                }
                #[cfg(feature = "test-support")]
                Request::MidiSent => return Ok(self.midi_sent(id, to)),
                #[cfg(feature = "test-support")]
                Request::InputPlug { name, channels } => {
                    return Ok(self.input_plug(id, &name, channels, to));
                }
                #[cfg(feature = "test-support")]
                Request::InputUnplug { name } => return Ok(self.input_unplug(id, &name, to)),
                #[cfg(feature = "test-support")]
                Request::InputAccess { access } => return Ok(self.input_access(id, access, to)),
                #[cfg(feature = "test-support")]
                Request::InputLtc {
                    name,
                    channel,
                    code,
                } => return Ok(self.input_ltc(id, &name, channel, code, to)),
                #[cfg(feature = "test-support")]
                Request::DisplayProbe { display, points } => {
                    self.display_probe(id, display, points, to);
                }
                request => return Err(ClientMessage::Request { id, request }),
            },
            ClientMessage::Close {
                id,
                doc,
                discard_changes,
            } => {
                let own = match from {
                    Addr::Doc(doc) => doc,
                    Addr::App => None,
                };
                let Some(doc) = doc.or(own) else {
                    fail(
                        to,
                        id,
                        ErrorCode::NoWorkspace,
                        "close names no workspace and this connection is bound to none",
                    );
                    return Ok(Flow::Continue);
                };
                match self.remove_doc(doc, discard_changes) {
                    Ok(()) => {
                        reply(to, ok(id, None));
                        self.closed(doc);
                    }
                    Err(e) => reply(to, failed(id, e)),
                }
            }
            ClientMessage::Panic { id } => {
                self.panic_all();
                reply(to, self.acted(id));
            }
            ClientMessage::Hotkey {
                id,
                key,
                modifiers,
                phase,
            } => {
                let hotkey = openlab_core::Hotkey { key, modifiers };
                let mark = |d: &super::Doc| (d.id, d.model.engine().head_rev());
                let marks: Vec<_> = self.docs.iter().map(mark).collect();
                let told = self.eng.called_off_told;
                match phase {
                    HotkeyPhase::Down => self.hotkey(&hotkey),
                    HotkeyPhase::Up => self.hotkey_released(&hotkey, |_, _| true),
                }
                for (doc, mark) in marks {
                    if let Some(mut cx) = self.cx_of(doc) {
                        cx.hotkey_pressed(mark);
                    }
                }
                if self.eng.called_off_told == told {
                    reply(to, self.acted(id));
                } else {
                    fail(to, id, ErrorCode::CommandRefused, CALLED_OFF);
                }
            }
            message => return Err(message),
        }
        Ok(Flow::Continue)
    }

    /// [`Self::app_scope`] for a sender that has no doc.
    pub(super) fn app_scope_alone(
        &mut self,
        message: ClientMessage,
        to: &ReplyTx,
    ) -> Result<Flow, ClientMessage> {
        self.app_scope(Addr::App, message, to)
    }

    /// The answer to an action in every open doc, right after it: where each one's order of events
    /// stands now.
    fn acted(&self, id: RequestId) -> ServerMessage {
        let docs = self.open_docs().map(|d| DocSeq {
            doc: d.id,
            seq: d.runtime_seq,
        });
        let data = ResultData::Acted {
            docs: docs.collect(),
        };
        ServerMessage::Result {
            id,
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(data),
            }),
        }
    }

    /// The OSC and plain-text state of the workspace in `doc`, for `osc_state`. `None`: OSC is
    /// not running.
    pub(super) fn workspace_osc_state(
        &mut self,
        doc: DocId,
    ) -> Option<(
        crate::net::OscState,
        Option<openlab_core::protocol::OscTextState>,
    )> {
        // A port changed a moment ago is opened before it is read back.
        self.sync_osc_listeners();
        let osc = self.eng.config.osc.as_ref()?;
        let ws = self.docs.iter().find(|d| d.id == doc)?.model.ws();
        let ports = crate::net::WorkspacePorts::of(&ws.settings);
        Some((
            osc.workspace_state(ws.id, ports),
            osc.workspace_text_state(ws.id, ports),
        ))
    }

    /// Keeps the workspaces' own OSC listeners in step with their `osc_port` and `osc_text_port`
    /// settings: one for each open workspace with either on a port other than the app-wide one.
    /// Cheap when nothing changed (one comparison of a few ports), so it runs every tick.
    pub(super) fn sync_osc_listeners(&mut self) {
        let Some(osc) = self.eng.config.osc.clone() else {
            return;
        };
        let wanted: Vec<_> = self
            .docs
            .iter()
            .map(|d| d.model.ws())
            .map(|ws| (ws.id, crate::net::WorkspacePorts::of(&ws.settings)))
            .filter(|(_, ports)| ports.own_listener())
            .collect();
        osc.sync_workspaces(&wanted);
    }
}

/// Who a client message comes from: a sender bound to a doc (`None`: it is closed, or none is
/// open for `Inbox::Client`), or an app connection.
#[derive(Clone, Copy, Debug)]
pub(super) enum Addr {
    Doc(Option<DocId>),
    App,
}

/// The answer to a workspace message with no doc to act on (none open, the one it names is
/// closed, or an app connection sent it): `no_workspace`; a shutdown still shuts down.
fn no_doc(message: ClientMessage, to: &ReplyTx) -> Flow {
    if let ClientMessage::Goodbye { shutdown: true } = message {
        return Flow::Shutdown;
    }
    let Some(id) = message.request_id() else {
        return Flow::Continue;
    };
    fail(to, id, ErrorCode::NoWorkspace, "no workspace is open");
    Flow::Continue
}

impl DocCx<'_> {
    /// The OSC task took a message for capture wait `capture`: if that wait is still on, it ends
    /// (the `document` saying so first) and the doc's connections get the address.
    fn osc_captured(&mut self, capture: u64, address: String) {
        if self.doc.osc_capture != Some(capture) {
            return;
        }
        self.doc.osc_capture = None;
        self.document();
        self.eng
            .out
            .send(Some(self.doc.id), ServerMessage::OscCaptured { address });
    }

    /// A message for this doc from `who`: a client of this computer's, or a guest whose message
    /// was admitted (`guests`).
    pub(super) fn client(&mut self, who: Editor, message: ClientMessage, to: &ReplyTx) -> Flow {
        let now = self.now();
        match message {
            ClientMessage::Transport { id, action } => {
                if self.calls_off(&action) == Some(CalledOff::Refused) {
                    if !self.eng.by_console {
                        self.press_lost(who, Some(&action));
                    }
                    fail(to, id, ErrorCode::CommandRefused, CALLED_OFF);
                    return Flow::Continue;
                }
                let outcome = match self.press(who, action, now) {
                    Ok(()) => Outcome::Ok(OkBody {
                        revision: None,
                        data: Some(ResultData::Transport {
                            seq: self.doc.runtime_seq,
                        }),
                    }),
                    Err(refused) => Outcome::Error(refused),
                };
                reply(to, ServerMessage::Result { id, outcome });
            }
            ClientMessage::Command {
                id,
                command,
                coalesce,
            } => {
                if coalesce
                    .as_ref()
                    .is_some_and(|k| k.len() > MAX_COALESCE_KEY)
                {
                    fail(
                        to,
                        id,
                        ErrorCode::BadRequest,
                        format!("coalesce key longer than {MAX_COALESCE_KEY} bytes"),
                    );
                    return Flow::Continue;
                }
                // Before the footprint: a raw paste becomes cues with ids only here.
                let command = match self.prepare_command(*command) {
                    Ok(command) => command,
                    Err(e) => {
                        reply(to, refused(id, &e));
                        return Flow::Continue;
                    }
                };
                if let Some(e) = self.stage_removal_refused(&command) {
                    reply(to, refused(id, &e));
                    return Flow::Continue;
                }
                let footprint = command.footprint();
                let sets_media = openlab_core::media_set_by(self.doc.model.ws(), &command);
                let by = self.edit_by(who, &command);
                let mut edit = self.doc.model.edit();
                let result = self.doc.history.execute_within(
                    by,
                    &mut edit,
                    command,
                    coalesce.as_deref(),
                    &mut self.doc.weight,
                );
                edit.ended(&footprint, &result);
                match result {
                    Ok(changed) => {
                        // An empty transaction, or an edit that sets what is already there,
                        // changed nothing and is no undo step: no revision, no
                        // `model_changed`, not dirty.
                        if changed {
                            self.edited(now, &footprint);
                            // A guest's files are in the show folder already.
                            if who.is_none() {
                                self.copy_on_add(sets_media);
                            }
                        }
                        reply(to, ok(id, Some(self.doc.revision)));
                    }
                    Err(e) => {
                        self.partly_changed(now, &e);
                        reply(to, refused(id, &e));
                    }
                }
            }
            ClientMessage::Undo { id } | ClientMessage::Redo { id } => {
                let undo = matches!(message, ClientMessage::Undo { .. });
                // The step about to be applied says what it changes.
                let step = self.doc.history.peek(who, undo);
                // A step that removes a stage in use is refused as the command would be; it
                // stays on the stack for once the cue is done.
                if let Some(e) = step.and_then(|c| self.stage_removal_refused(c)) {
                    // Beside others nobody waits behind it.
                    if self.doc.history.give_up(who, undo) {
                        self.document();
                    }
                    reply(to, refused(id, &e));
                    return Flow::Continue;
                }
                // A step that removes an active cue (an undo of its add, a redo of its delete)
                // is performed, as QLab 5 does; the engine stops the cue as it stops a deleted
                // one when it follows the edit.
                let mut edit = self.doc.model.edit();
                let result =
                    self.doc
                        .history
                        .step_within(who, &mut edit, undo, &mut self.doc.weight);
                match result {
                    Ok(done) => {
                        edit.ended(&done.footprint, &Ok(done.changed));
                        if done.changed {
                            self.edited(now, &done.footprint);
                        } else if done.stepped {
                            // Nothing of the step fitted: it is done with all the same.
                            self.document();
                        }
                        if let Some(e) = &done.refused {
                            reply(to, refused(id, e));
                            return Flow::Continue;
                        }
                        self.tell_left_out(undo, &done);
                        let revision = done.changed.then_some(self.doc.revision);
                        reply(to, ok(id, revision));
                    }
                    Err(e) => {
                        edit.ended(&Footprint::default(), &Err(e.clone()));
                        self.partly_changed(now, &e);
                        reply(to, refused(id, &e));
                    }
                }
            }
            ClientMessage::Request { id, request } => match request {
                Request::Snapshot => {
                    // The loaded cues' places are not in a snapshot: they go out again with the
                    // next progress pass, for this client and any other.
                    self.doc.last_loaded.clear();
                    self.doc.last_patch_levels.clear();
                    self.doc.timecode_in.resend();
                    reply(
                        to,
                        ServerMessage::Snapshot {
                            snapshot: Box::new(self.doc.snapshot()),
                        },
                    );
                    reply(to, ok(id, None));
                }
                Request::SetShowMode { on } => {
                    if self.doc.show_mode != on {
                        self.doc.show_mode = on;
                        // Nothing is copied while the show runs, and no OSC message is taken
                        // for a settings field: it is meant for the show.
                        if on {
                            self.eng.copies.stop_doc(self.doc.id);
                            self.doc.osc_capture = None;
                            self.doc.midi_capture = None;
                        }
                        self.document();
                    }
                    reply(to, ok(id, None));
                }
                Request::SetLiveFadePreview { on } => {
                    if self.doc.model.engine().live_fade_preview() != on {
                        self.doc.model.set_live_fade_preview(on);
                        self.document();
                    }
                    reply(to, ok(id, None));
                }
                Request::SetAlwaysAudition { on } => {
                    if self.doc.always_audition != on {
                        self.doc.always_audition = on;
                        self.eng.audition_ahead_due();
                        self.doc.warnings_dirty = true;
                        self.document();
                    }
                    reply(to, ok(id, None));
                }
                Request::SetAuditionWindows { open, every } => {
                    match self.set_audition_windows(open, every) {
                        Ok(()) => reply(to, ok(id, None)),
                        Err(e) => reply(to, failed(id, e)),
                    }
                }
                Request::SetMidiCapture { on: true } if self.doc.show_mode => {
                    // A wait in a running show would swallow the next GO a desk sends.
                    let message = "a MIDI message cannot be captured in Show Mode";
                    fail(to, id, ErrorCode::CommandRefused, message);
                }
                Request::SetMidiCapture { on } => {
                    self.doc.midi_capture = on.then(|| {
                        self.doc.midi_capture_serial = self.doc.midi_capture_serial.wrapping_add(1);
                        self.doc.midi_capture_serial
                    });
                    self.document();
                    reply(to, ok(id, None));
                }
                Request::SetOscCapture { on: true } if self.doc.show_mode => {
                    // A wait in a running show would swallow the next GO a console sends.
                    let message = "an OSC address cannot be captured in Show Mode";
                    fail(to, id, ErrorCode::CommandRefused, message);
                }
                Request::SetOscCapture { on } => {
                    self.doc.osc_capture = on.then(|| {
                        self.doc.osc_capture_serial = self.doc.osc_capture_serial.wrapping_add(1);
                        self.doc.osc_capture_serial
                    });
                    self.document();
                    reply(to, ok(id, None));
                }
                Request::ListPatchMappings => {
                    let workspace = self.doc.model.ws().id;
                    let patches = self
                        .doc
                        .model
                        .ws()
                        .patches
                        .iter()
                        .map(|p| PatchMappingEntry {
                            patch: p.id,
                            mapping: self
                                .eng
                                .config
                                .machine
                                .patch_mapping(workspace, p.id)
                                .cloned(),
                            resolution: self.eng.patches.resolution(self.doc.id, p.id).map(|r| {
                                WireResolution::with_reason(r, self.eng.unusable_reason(r))
                            }),
                        })
                        .collect();
                    reply(
                        to,
                        ServerMessage::Result {
                            id,
                            outcome: Outcome::Ok(OkBody {
                                revision: None,
                                data: Some(ResultData::PatchMappings { patches }),
                            }),
                        },
                    );
                }
                Request::SequenceSpan { cue } => {
                    let span = self
                        .doc
                        .model
                        .engine()
                        .sequence_span(self.doc.model.ws(), cue);
                    reply(
                        to,
                        ServerMessage::Result {
                            id,
                            outcome: Outcome::Ok(OkBody {
                                revision: None,
                                data: Some(ResultData::SequenceSpan { span }),
                            }),
                        },
                    );
                }
                Request::PreshowCheck => {
                    let report = self.preshow_report();
                    reply(
                        to,
                        ServerMessage::Result {
                            id,
                            outcome: Outcome::Ok(OkBody {
                                revision: None,
                                data: Some(ResultData::PreshowCheck(Box::new(report))),
                            }),
                        },
                    );
                }
                Request::Waveform {
                    cue,
                    start,
                    end,
                    buckets,
                } => self.waveform(id, cue, (start, end, buckets), to),
                // For guests, whose requests `Control::do_read` carries out.
                Request::ListShowFiles { .. } => {
                    let why = "files are chosen on this computer with its own dialog";
                    fail(to, id, ErrorCode::Unsupported, why);
                }
                // Nor does it need a small picture of a file it can open.
                Request::CueStill { .. } => {
                    let why = "the file is on this computer";
                    fail(to, id, ErrorCode::Unsupported, why);
                }
                // Saves come through [`Control::save`], which knows the other docs.
                request => self.doc_request(id, request, to, Default::default()),
            },
            ClientMessage::Goodbye { shutdown: true } => return Flow::Shutdown,
            // The network layer handles the handshake and closing.
            ClientMessage::Hello { .. } | ClientMessage::Goodbye { .. } => {}
            // App-scope: [`Control::app_scope`] takes them before any doc does.
            ClientMessage::Close { id, .. }
            | ClientMessage::Panic { id }
            | ClientMessage::Hotkey { id, .. } => fail(
                to,
                id,
                ErrorCode::Internal,
                "an app-scope message reached a workspace",
            ),
        }
        Flow::Continue
    }
}

/// The id of a message from OSC that the control loop holds back too, when its input went off while it was
/// in line behind that. A stop or pause sent while it was on is done: its sound may be gone already.
fn held_back(message: &ClientMessage) -> Option<RequestId> {
    match message {
        ClientMessage::Transport { id, action } => (!stops_all(action)
            && called_off(action, false) != Some(CalledOff::Done))
        .then_some(*id),
        ClientMessage::Command { id, .. } | ClientMessage::Request { id, .. } => Some(*id),
        _ => None,
    }
}

impl Control {
    /// Sets one Override Controls switch, the others left as they are.
    fn set_override(&mut self, switch: OverrideSwitch, enabled: bool) {
        let off = !enabled;
        let mut midi = self.eng.midi.overrides;
        match switch {
            OverrideSwitch::NetworkExternalOutput => {
                self.eng.set_network_output(NetworkOutputOverrides {
                    external_disabled: off,
                    ..self.eng.network_output()
                });
            }
            OverrideSwitch::NetworkLocalOutput => {
                self.eng.set_network_output(NetworkOutputOverrides {
                    local_disabled: off,
                    ..self.eng.network_output()
                });
            }
            OverrideSwitch::TimecodeInput => self.set_timecode_input_disabled(off),
            OverrideSwitch::TimecodeOutput => self.eng.set_timecode_disabled(off),
            OverrideSwitch::MidiInput => midi.voice_input_disabled = off,
            OverrideSwitch::MidiOutput => midi.voice_output_disabled = off,
            OverrideSwitch::MscInput => midi.msc_input_disabled = off,
            OverrideSwitch::MscOutput => midi.msc_output_disabled = off,
            OverrideSwitch::SysexInput => midi.sysex_input_disabled = off,
            OverrideSwitch::SysexOutput => midi.sysex_output_disabled = off,
            OverrideSwitch::NetworkExternalInput => {
                self.set_network_input_disabled(off, self.eng.network_local_input_disabled);
            }
            OverrideSwitch::NetworkLocalInput => {
                self.set_network_input_disabled(self.eng.network_external_input_disabled, off);
            }
        }
        self.eng.set_midi_overrides(midi);
        self.publish_overrides();
    }

    /// Tells the OSC listeners which switches are off.
    fn publish_overrides(&self) {
        let Some(osc) = &self.eng.config.osc else {
            return;
        };
        let off = (OverrideSwitch::ALL.into_iter())
            .filter(|switch| self.is_switched_off(*switch))
            .fold(0, |bits, switch| bits | switch.bit());
        osc.publish_overrides(off);
    }

    fn is_switched_off(&self, switch: OverrideSwitch) -> bool {
        let midi = self.eng.midi.overrides;
        match switch {
            OverrideSwitch::NetworkExternalOutput => self.eng.network_output().external_disabled,
            OverrideSwitch::NetworkLocalOutput => self.eng.network_output().local_disabled,
            OverrideSwitch::TimecodeInput => self.eng.timecode_input_disabled,
            OverrideSwitch::TimecodeOutput => self.eng.timecode_disabled(),
            OverrideSwitch::MidiInput => midi.voice_input_disabled,
            OverrideSwitch::MidiOutput => midi.voice_output_disabled,
            OverrideSwitch::MscInput => midi.msc_input_disabled,
            OverrideSwitch::MscOutput => midi.msc_output_disabled,
            OverrideSwitch::SysexInput => midi.sysex_input_disabled,
            OverrideSwitch::SysexOutput => midi.sysex_output_disabled,
            OverrideSwitch::NetworkExternalInput => self.eng.network_external_input_disabled,
            OverrideSwitch::NetworkLocalInput => self.eng.network_local_input_disabled,
        }
    }
}
