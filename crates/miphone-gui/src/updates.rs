//! Looks for newer versions of the program and installs them.

use std::time::{Duration, Instant};

use eframe::egui;
use miphone::update::{self, Release};
use miphone::{tr, trf};

use crate::App;

/// What is known about a newer version of the program.
pub enum UpdateState {
    Unknown,
    /// The user asked to look for one.
    Checking,
    /// There is none.
    Current,
    Available(Release),
    Installing(Release),
    /// It is in place; the program starts again as soon as no call is in the way.
    Restarting,
    /// What went wrong, and the page of the release to get it by hand.
    Failed { error: String, page: Option<String> },
}

/// Results of the background tasks that look for and install updates.
pub enum UpdateMessage {
    /// `asked`: the user looked for updates, as opposed to the program by itself.
    Checked { result: Result<Option<Release>, String>, asked: bool },
    /// The path of the program to start again.
    Installed(Result<std::path::PathBuf, String>),
}

/// The program looks for updates at its start and then again after this time.
const UPDATE_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

impl App {
    /// Asks GitHub for a newer version, if this build knows where its releases are.
    pub fn look_for_update(&mut self, ctx: &egui::Context, asked: bool) {
        let Some(repository) = update::REPOSITORY else { return };
        if !update::can_install() {
            return;
        }
        if matches!(self.update, UpdateState::Checking | UpdateState::Installing(_) | UpdateState::Restarting) {
            return;
        }
        self.last_update_check = Some(Instant::now());
        if asked {
            self.update = UpdateState::Checking;
        }
        let (tx, ctx) = (self.update_results.0.clone(), ctx.clone());
        self.runtime.spawn(async move {
            let result = update::check(repository, update::CURRENT).await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(UpdateMessage::Checked { result, asked });
            ctx.request_repaint();
        });
    }

    /// Downloads the update and puts it in the place of the program.
    fn install_update(&mut self, ctx: &egui::Context, release: Release) {
        self.update = UpdateState::Installing(release.clone());
        let (tx, ctx) = (self.update_results.0.clone(), ctx.clone());
        self.runtime.spawn(async move {
            let result = update::install(&release).await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(UpdateMessage::Installed(result));
            ctx.request_repaint();
        });
    }

    /// Looks for updates from time to time, takes in what came of it and starts the
    /// updated program when no call is in the way.
    pub fn update_updates(&mut self, ctx: &egui::Context) {
        if self.update_check && !self.demo && self.last_update_check.is_none_or(|at| at.elapsed() >= UPDATE_INTERVAL) {
            self.look_for_update(ctx, false);
        }
        let messages: Vec<UpdateMessage> = self.update_results.1.try_iter().collect();
        for message in messages {
            match message {
                UpdateMessage::Checked { result: Ok(Some(release)), asked } => {
                    let known = matches!(&self.update, UpdateState::Available(old) if old.version == release.version);
                    // Asked once per version found, and not at all for one the user skipped.
                    if asked || (!known && self.skipped_update.as_deref() != Some(release.version.as_str())) {
                        self.update_window = true;
                    }
                    self.update = UpdateState::Available(release);
                }
                UpdateMessage::Checked { result: Ok(None), .. } => self.update = UpdateState::Current,
                UpdateMessage::Checked { result: Err(error), asked } => {
                    // A search nobody asked for fails quietly; the next one may work.
                    if asked {
                        self.update = UpdateState::Failed { error: trf!("Die Suche nach Updates ist fehlgeschlagen: {error}", "Looking for updates failed: {error}"), page: None };
                    }
                }
                UpdateMessage::Installed(Ok(program)) => {
                    self.restart = Some(program);
                    self.update = UpdateState::Restarting;
                }
                UpdateMessage::Installed(Err(error)) => {
                    let page = match &self.update {
                        UpdateState::Installing(release) => Some(release.page.clone()),
                        _ => None,
                    };
                    self.update = UpdateState::Failed { error: trf!("Das Update konnte nicht installiert werden: {error}", "The update could not be installed: {error}"), page };
                    self.update_window = true;
                }
            }
        }
        // Closing signs the softphone off first, see `handle_close`; `on_exit` starts the new one.
        if self.restart.is_some() && self.closing.is_none() && self.state.call.is_none() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// The window that offers an update and shows how its installation goes. It stays away
    /// during a call.
    pub fn update_window(&mut self, ctx: &egui::Context) {
        if !self.update_window || self.closing.is_some() || self.state.call.is_some() {
            return;
        }
        let mut install = None;
        egui::Modal::new(egui::Id::unique("update")).show(ctx, |ui| {
            ui.set_width(280.0);
            match &self.update {
                UpdateState::Available(release) => {
                    ui.heading(tr!("Update verfügbar", "Update available"));
                    ui.add_space(6.0);
                    ui.label(trf!("miphone {} ist verfügbar. Installiert ist {}.", "miphone {} is available. Installed is {}.", release.version, update::CURRENT));
                    ui.hyperlink_to(tr!("Was ist neu?", "What's new?"), &release.page);
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(tr!("Zum Aktualisieren meldet sich miphone ab und startet neu.", "To update, miphone signs out and starts again.")).weak().small());
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button(tr!("Jetzt aktualisieren", "Update now")).clicked() {
                            install = Some(release.clone());
                        }
                        if ui.button(tr!("Später", "Later")).clicked() {
                            self.update_window = false;
                        }
                        if ui.button(tr!("Überspringen", "Skip")).on_hover_text(tr!("Nach dieser Version nicht mehr fragen", "Do not ask about this version again")).clicked() {
                            self.skipped_update = Some(release.version.clone());
                            self.update_window = false;
                        }
                    });
                }
                UpdateState::Installing(release) => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(22.0));
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new(trf!("miphone {} wird geladen ...", "Downloading miphone {} ...", release.version)).size(16.0));
                    });
                }
                UpdateState::Failed { error, page } => {
                    ui.heading(tr!("Update fehlgeschlagen", "Update failed"));
                    ui.add_space(6.0);
                    ui.label(error);
                    if let Some(page) = page {
                        ui.hyperlink_to(tr!("Zur Seite der Version", "Go to the page of the version"), page);
                    }
                    ui.add_space(10.0);
                    if ui.button(tr!("Schließen", "Close")).clicked() {
                        self.update_window = false;
                    }
                }
                UpdateState::Unknown | UpdateState::Checking | UpdateState::Current | UpdateState::Restarting => self.update_window = false,
            }
        });
        if !self.update_window && self.skipped_update.is_some() {
            self.persist();
        }
        if let Some(release) = install {
            self.install_update(ctx, release);
        }
    }
}
