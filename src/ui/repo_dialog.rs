use crate::app::{AppCore, UiEvent};
use crate::config::APP_NAME;
use crate::i18n;
use crate::repo;
use crate::ui::{run_async, show_alert, show_confirm};
use gtk4 as gtk;
use gtk::prelude::*;
use libadwaita as adw;
use adw::prelude::*;
use std::cell::RefCell;
use std::fs;
use std::rc::Rc;
use std::sync::Arc;

pub fn present_repo_dialog(parent: &impl IsA<gtk::Widget>, app: Arc<AppCore>) {
    let dlg = adw::Dialog::builder()
        .title(&i18n::tr("repo_manager.title"))
        .content_width(580)
        .content_height(600)
        .build();

    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    toolbar.add_top_bar(&header);

    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();

    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(16)
        .margin_top(16)
        .margin_bottom(24)
        .margin_start(16)
        .margin_end(16)
        .build();

    let add_group = adw::PreferencesGroup::builder()
        .title(gtk::glib::markup_escape_text(&i18n::tr(
            "repo_manager.add_repo_title",
        )))
        .description(gtk::glib::markup_escape_text(&i18n::tr("gtk_ui.repo_hint_desc")))
        .build();

    let url_row = adw::EntryRow::builder()
        .use_markup(false)
        .title(&i18n::tr("repo_manager.repo_placeholder"))
        .build();
    let branch_row = adw::EntryRow::builder()
        .use_markup(false)
        .title(&i18n::tr("repo_manager.branch_placeholder"))
        .build();
    add_group.add(&url_row);
    add_group.add(&branch_row);

    let add_btn_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("repo_manager.add_button"))
        .build();
    let add_btn = gtk::Button::builder()
        .label(&i18n::tr("repo_manager.add_button"))
        .valign(gtk::Align::Center)
        .css_classes(["suggested-action"])
        .build();
    add_btn_row.add_suffix(&add_btn);
    add_btn_row.set_activatable_widget(Some(&add_btn));
    add_group.add(&add_btn_row);
    root.append(&add_group);

    let repos_container = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .build();
    root.append(&repos_container);

    scroll.set_child(Some(&root));
    toolbar.set_content(Some(&scroll));
    dlg.set_child(Some(&toolbar));

    let populate: Rc<RefCell<Box<dyn Fn()>>> = Rc::new(RefCell::new(Box::new(|| {})));
    let pop_weak = Rc::downgrade(&populate);
    let app_pop = Arc::clone(&app);
    let rc_box = repos_container.clone();
    let dlg_ref = dlg.clone();

    *populate.borrow_mut() = Box::new(move || {
        while let Some(ch) = rc_box.first_child() {
            rc_box.remove(&ch);
        }
        let repos = app_pop.block_on(app_pop.db.get_repositories());
        for r in repos {
            if r.id == crate::models::CUSTOM_REPO_ID {
                continue;
            }
            let manifests = app_pop.block_on(app_pop.db.get_manifests_by_repository_id(&r.id));
            let is_official = r.github_id == "TwintailTeam/game-manifests"
                || r.github_id == "TwintailTeam/runner-manifests";

            let group = adw::PreferencesGroup::builder()
                .title(gtk::glib::markup_escape_text(&r.github_id))
                .description(gtk::glib::markup_escape_text(&i18n::tr_vars(
                    "gtk_ui.repo_manifests_count",
                    &[("count", &manifests.len().to_string())],
                )))
                .build();

            if !is_official {
                let del_btn = gtk::Button::builder()
                    .icon_name("user-trash-symbolic")
                    .tooltip_text(&i18n::tr("runners_page.remove_tooltip"))
                    .css_classes(["flat", "destructive-action"])
                    .valign(gtk::Align::Center)
                    .build();
                group.set_header_suffix(Some(&del_btn));

                let app_del = Arc::clone(&app_pop);
                let r_id = r.id.clone();
                let r_gh = r.github_id.clone();
                let pop_w = pop_weak.clone();
                let d_parent = dlg_ref.clone();
                del_btn.connect_clicked(move |_| {
                    let app2 = Arc::clone(&app_del);
                    let rid = r_id.clone();
                    let rgh = r_gh.clone();
                    let pw = pop_w.clone();
                    show_confirm(
                        &d_parent,
                        &i18n::tr("runners_page.remove_tooltip"),
                        &format!("{rgh}"),
                        &i18n::tr("gtk_ui.cancel"),
                        &i18n::tr("runners_page.remove_tooltip"),
                        true,
                        move || {
                            app2.block_on(async {
                                let ms = app2.db.get_manifests_by_repository_id(&rid).await;
                                for m in ms {
                                    let _ = app2.db.delete_manifest_by_id(&m.id).await;
                                }
                                let _ = app2.db.delete_repository_by_id(&rid).await;
                                let dir = app2.data_dir.join("manifests").join(&rgh);
                                if dir.exists() {
                                    let _ = fs::remove_dir_all(dir);
                                }
                                repo::load_manifests(&app2.db, &app2.loaders, &app2.data_dir).await;
                            });
                            app2.emit(UiEvent::RepositoriesChanged);
                            if let Some(p) = pw.upgrade() {
                                (p.borrow())();
                            }
                        },
                    );
                });
            }

            if manifests.is_empty() {
                let empty_row = adw::ActionRow::builder()
                    .use_markup(false)
                    .title(&i18n::tr("gtk_ui.repo_empty_runner"))
                    .build();
                group.add(&empty_row);
            } else {
                for m in manifests {
                    let sw = adw::SwitchRow::builder()
                        .use_markup(false)
                        .title(&m.display_name)
                        .subtitle(&m.filename)
                        .active(m.enabled)
                        .build();
                    let app_t = Arc::clone(&app_pop);
                    let mid = m.id.clone();
                    sw.connect_active_notify(move |row| {
                        let active = row.is_active();
                        let app_bg = Arc::clone(&app_t);
                        let id_bg = mid.clone();
                        app_t.rt.spawn(async move {
                            app_bg.db.update_manifest_enabled_by_id(&id_bg, active).await;
                            repo::load_manifests(&app_bg.db, &app_bg.loaders, &app_bg.data_dir)
                                .await;
                            app_bg.emit(UiEvent::RepositoriesChanged);
                            app_bg.emit(UiEvent::InstallsChanged);
                        });
                    });
                    group.add(&sw);
                }
            }
            rc_box.append(&group);
        }
    });

    (populate.borrow())();

    let app_add = Arc::clone(&app);
    let pop_w = Rc::downgrade(&populate);
    let dlg_add = dlg.clone();
    add_btn.connect_clicked(move |btn| {
        let url = url_row.text().to_string();
        let br = branch_row.text().to_string();
        if url.trim().is_empty() {
            return;
        }
        btn.set_sensitive(false);
        let btn_weak = btn.downgrade();
        let url_weak = url_row.downgrade();
        let br_weak = branch_row.downgrade();
        let pw = pop_w.clone();
        let dlg_w = dlg_add.downgrade();
        let app_fut = Arc::clone(&app_add);

        run_async(
            &app_add,
            async move {
                let manifests_dir = app_fut.data_dir.join("manifests");
                let br_opt = if br.trim().is_empty() {
                    None
                } else {
                    Some(br.trim())
                };
                let res =
                    repo::clone_new_repository(&app_fut.db, &manifests_dir, url.trim(), br_opt)
                        .await;
                if res.as_ref().copied().unwrap_or(false) {
                    repo::load_manifests(&app_fut.db, &app_fut.loaders, &app_fut.data_dir).await;
                    app_fut.emit(UiEvent::RepositoriesChanged);
                    app_fut.emit(UiEvent::InstallsChanged);
                }
                res
            },
            move |res| {
                if let Some(b) = btn_weak.upgrade() {
                    b.set_sensitive(true);
                }
                match res {
                    Ok(true) => {
                        if let Some(u) = url_weak.upgrade() {
                            u.set_text("");
                        }
                        if let Some(br_w) = br_weak.upgrade() {
                            br_w.set_text("");
                        }
                        if let Some(p) = pw.upgrade() {
                            (p.borrow())();
                        }
                    }
                    Ok(false) => {
                        if let Some(d) = dlg_w.upgrade() {
                            show_alert(
                                &d,
                                APP_NAME,
                                &i18n::tr("dialogs.repo_clone_failed"),
                                &i18n::tr("dialogs.buttons.ok"),
                            );
                        }
                    }
                    Err(e) => {
                        if let Some(d) = dlg_w.upgrade() {
                            show_alert(&d, APP_NAME, &e, &i18n::tr("dialogs.buttons.ok"));
                        }
                    }
                }
            },
        );
    });

    dlg.present(Some(parent));
}
