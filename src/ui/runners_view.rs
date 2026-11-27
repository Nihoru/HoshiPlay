use crate::app::{AppCore, DownloadProgressInfo};
use crate::backend::{runners, shortcuts};
use crate::i18n;
use crate::ui::show_confirm;
use gtk4 as gtk;
use gtk::prelude::*;
use libadwaita as adw;
use adw::prelude::*;
use std::collections::HashSet;
use std::sync::Arc;

#[derive(Clone)]
pub struct RunnersView {
    pub widget: gtk::Box,
    app: Arc<AppCore>,
    title_lbl: gtk::Label,
    sub_lbl: gtk::Label,
    search_entry: gtk::SearchEntry,
    only_installed_sw: gtk::ToggleButton,
    list_box: gtk::Box,
}

impl RunnersView {
    pub fn new(app: Arc<AppCore>) -> Self {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(16)
            .margin_bottom(24)
            .margin_start(20)
            .margin_end(20)
            .build();

        let clamp_top = adw::Clamp::builder().maximum_size(940).build();
        let top_bar = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(10)
            .build();
        let title_col = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .build();
        let title_lbl = gtk::Label::builder()
            .label(&i18n::tr("runners_page.title"))
            .halign(gtk::Align::Start)
            .css_classes(["title-2"])
            .build();
        let sub_lbl = gtk::Label::builder()
            .label(&i18n::tr("launcher_settings.linux.default_runner_path.description"))
            .halign(gtk::Align::Start)
            .css_classes(["caption", "dim-label"])
            .build();
        title_col.append(&title_lbl);
        title_col.append(&sub_lbl);
        top_bar.append(&title_col);

        let only_installed_sw = gtk::ToggleButton::builder()
            .label(&i18n::tr("gtk_ui.installed_only"))
            .valign(gtk::Align::Center)
            .build();
        let search_entry = gtk::SearchEntry::builder()
            .placeholder_text(&i18n::tr("gtk_ui.filter_runners"))
            .width_request(210)
            .valign(gtk::Align::Center)
            .build();
        top_bar.append(&only_installed_sw);
        top_bar.append(&search_entry);
        clamp_top.set_child(Some(&top_bar));
        root.append(&clamp_top);

        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let clamp = adw::Clamp::builder()
            .maximum_size(940)
            .tightening_threshold(600)
            .build();
        let list_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .build();
        clamp.set_child(Some(&list_box));
        scroll.set_child(Some(&clamp));
        root.append(&scroll);

        let view = Self {
            widget: root,
            app,
            title_lbl,
            sub_lbl,
            search_entry: search_entry.clone(),
            only_installed_sw: only_installed_sw.clone(),
            list_box,
        };

        {
            let v = view.clone();
            search_entry.connect_search_changed(move |_| v.refresh());
        }
        {
            let v = view.clone();
            only_installed_sw.connect_toggled(move |_| v.refresh());
        }

        view.refresh();
        view
    }

    pub fn retranslate(&self) {
        self.title_lbl.set_label(&i18n::tr("runners_page.title"));
        self.sub_lbl.set_label(&i18n::tr(
            "launcher_settings.linux.default_runner_path.description",
        ));
        self.only_installed_sw
            .set_label(&i18n::tr("gtk_ui.installed_only"));
        self.search_entry
            .set_placeholder_text(Some(&i18n::tr("gtk_ui.filter_runners")));
        self.refresh();
    }

    pub fn on_progress(&self, _info: &DownloadProgressInfo) {}

    pub fn refresh(&self) {
        let q_state = self
            .app
            .downloads
            .queue
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|q| q.get_state());
        self.refresh_with_queue_state(q_state.as_ref());
    }

    pub fn refresh_with_queue_state(
        &self,
        q_state: Option<&crate::backend::download_queue::QueueStatePayload>,
    ) {
        while let Some(ch) = self.list_box.first_child() {
            self.list_box.remove(&ch);
        }

        let query = self.search_entry.text().to_lowercase();
        let only_inst = self.only_installed_sw.is_active();
        let installed = runners::list_installed_runners(&self.app);
        let installed_set: HashSet<String> = installed
            .iter()
            .filter(|r| r.is_installed)
            .map(|r| r.version.clone())
            .collect();

        let manifests = self.app.get_compatibility_manifests(None);
        let group = adw::PreferencesGroup::new();

        let mut any_family = false;
        for mf in manifests {
            let matching_versions: Vec<_> = mf
                .versions
                .iter()
                .filter(|v| {
                    let is_i = installed_set.contains(&v.version);
                    if only_inst && !is_i {
                        return false;
                    }
                    query.is_empty()
                        || mf.display_name.to_lowercase().contains(&query)
                        || v.version.to_lowercase().contains(&query)
                })
                .collect();

            if matching_versions.is_empty() {
                continue;
            }
            any_family = true;

            let installed_in_family = matching_versions
                .iter()
                .filter(|v| installed_set.contains(&v.version))
                .count();

            let expander = adw::ExpanderRow::builder()
                .use_markup(false)
                .title(&mf.display_name)
                .subtitle(&i18n::tr_vars(
                    "runners_page.installed_count",
                    &[
                        ("installed", &installed_in_family.to_string()),
                        ("total", &matching_versions.len().to_string()),
                    ],
                ))
                .expanded(installed_in_family > 0 || !query.is_empty())
                .build();

            for ver in matching_versions.into_iter().take(40) {
                let is_i = installed_set.contains(&ver.version);
                let is_dl = q_state
                    .as_ref()
                    .map(|q| {
                        q.running.iter().any(|r| r.install_id == ver.version)
                            || q.queued.iter().any(|r| r.install_id == ver.version)
                    })
                    .unwrap_or(false);

                let row = adw::ActionRow::builder()
                    .use_markup(false)
                    .title(&ver.version)
                    .build();

                if is_i {
                    let chip = gtk::Label::builder()
                        .label(&i18n::tr("runners_page.installed_label"))
                        .css_classes(["accent-chip"])
                        .valign(gtk::Align::Center)
                        .build();
                    let open_btn = gtk::Button::builder()
                        .icon_name("folder-open-symbolic")
                        .tooltip_text(&i18n::tr("runners_page.open_folder_tooltip"))
                        .valign(gtk::Align::Center)
                        .build();
                    let rm_btn = gtk::Button::builder()
                        .icon_name("user-trash-symbolic")
                        .tooltip_text(&i18n::tr("runners_page.remove_tooltip"))
                        .css_classes(["flat", "destructive-action"])
                        .valign(gtk::Align::Center)
                        .build();

                    {
                        let app2 = Arc::clone(&self.app);
                        let ver_s = ver.version.clone();
                        open_btn.connect_clicked(move |_| {
                            if let Some(gs) = app2.get_settings() {
                                let p = std::path::Path::new(&gs.default_runner_path).join(&ver_s);
                                shortcuts::open_uri(&format!("file://{}", p.to_string_lossy()));
                            }
                        });
                    }
                    {
                        let app2 = Arc::clone(&self.app);
                        let ver_s = ver.version.clone();
                        let w = self.widget.clone();
                        rm_btn.connect_clicked(move |_| {
                            let a = Arc::clone(&app2);
                            let vs = ver_s.clone();
                            let vs_cb = vs.clone();
                            show_confirm(
                                &w,
                                &i18n::tr("runners_page.remove_tooltip"),
                                &vs,
                                &i18n::tr("gtk_ui.cancel"),
                                &i18n::tr("runners_page.remove_tooltip"),
                                true,
                                move || {
                                    runners::remove_installed_runner(&a, &vs_cb);
                                },
                            );
                        });
                    }

                    row.add_suffix(&chip);
                    row.add_suffix(&open_btn);
                    row.add_suffix(&rm_btn);
                } else if is_dl {
                    let chip = gtk::Label::builder()
                        .label(&i18n::tr("gtk_ui.queued_downloading"))
                        .css_classes(["meta-chip"])
                        .valign(gtk::Align::Center)
                        .build();
                    row.add_suffix(&chip);
                } else {
                    let dl_btn = gtk::Button::builder()
                        .label(&i18n::tr("runners_page.install_button"))
                        .valign(gtk::Align::Center)
                        .build();
                    let app2 = Arc::clone(&self.app);
                    let ver_s = ver.version.clone();
                    dl_btn.connect_clicked(move |b| {
                        b.set_sensitive(false);
                        runners::add_installed_runner(&app2, &ver_s);
                    });
                    row.add_suffix(&dl_btn);
                }

                expander.add_row(&row);
            }
            group.add(&expander);
        }

        if any_family {
            self.list_box.append(&group);
        } else {
            self.list_box.append(
                &adw::StatusPage::builder()
                    .icon_name("system-search-symbolic")
                    .title(&i18n::tr("runners_page.no_runners"))
                    .description(&i18n::tr("runners_page.no_runners_description"))
                    .build(),
            );
        }
    }
}
