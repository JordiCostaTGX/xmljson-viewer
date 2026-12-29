use super::*;
use eframe::egui::{Pos2, RawInput, Rect, vec2};

fn unique_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

fn wait(app: &mut App, done: impl Fn(&App) -> bool) {
    let start = Instant::now();
    while !done(app) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "Timeout: {}",
            app.tabs[app.active].status
        );
        if let Ok(reply) = app.replies.recv_timeout(Duration::from_millis(50)) {
            app.accept(reply);
        }
    }
}

fn current(app: &App) -> bool {
    app.tabs[app.active].tree_current()
}

fn load(app: &mut App, index: usize, text: &str, kind: Kind) {
    app.active = index;
    let tab = &mut app.tabs[index];
    tab.editor.set_text(text);
    tab.seen_version = tab.editor.version();
    app.parse(index, Some(kind));
    wait(app, current);
}

#[test]
fn opens_embedded_documents_without_changing_the_source() {
    for (source, outer, inner, expected) in [
        (
            r#"{"da:ta": "\u003croot\u003e\n<item/>\u003c/root\u003e"}"#,
            Kind::Json,
            Kind::Xml,
            "<root>\n<item/></root>",
        ),
        (
            r#"<data>{&quot;value&quot;:&quot;a &amp; b&quot;}</data>"#,
            Kind::Xml,
            Kind::Json,
            r#"{"value":"a & b"}"#,
        ),
        (
            r#"<data><![CDATA[["&amp;"]]]></data>"#,
            Kind::Xml,
            Kind::Json,
            r#"["&amp;"]"#,
        ),
    ] {
        let mut app = App::new(None);
        load(&mut app, 0, source, outer);
        let original = &app.tabs[0];
        app.perform(
            Action::OpenEmbedded {
                tab: original.id,
                node: 1,
            },
            &egui::Context::default(),
            None,
        );
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.active, 1);
        wait(&mut app, current);
        assert_eq!(app.tabs[1].kind, Some(inner));
        assert_eq!(app.tabs[1].editor.text(), expected);
        assert_eq!(app.tabs[0].editor.text(), source);
        assert!(!app.tabs[0].dirty);
        assert!(app.tabs[1].path.is_none());
    }
}

#[test]
fn embedded_open_skips_plain_text_and_stale_tree_nodes() {
    let mut app = App::new(None);
    load(&mut app, 0, r#"["Not an XML document"]"#, Kind::Json);
    let tab = app.tabs[0].id;
    app.open_embedded(tab, 1);
    assert_eq!(app.tabs.len(), 1);
    assert_eq!(app.tabs[0].status, "This node does not contain XML");

    load(&mut app, 0, r#"["<root/>"]"#, Kind::Json);
    app.tabs[0].editor.set_text("[]");
    app.open_embedded(tab, 1);
    assert_eq!(app.tabs.len(), 1);
    assert!(!app.tabs[0].tree_current());
}

#[test]
fn worker_reports_io_errors_and_preserves_invalid_source() {
    let directory = unique_path("xmljson-worker");
    fs::create_dir(&directory).unwrap();
    let path = directory.join("invalid.json");
    fs::write(&path, "{\"a\":").unwrap();
    let (send, receive) = worker(|| {});
    let revision = Arc::new(AtomicU64::new(0));
    send.send(Job {
        tab: 1,
        revision: 0,
        current: revision.clone(),
        task: Task::Open(path.clone()),
    })
    .unwrap();
    match receive.recv_timeout(Duration::from_secs(5)).unwrap().output {
        Output::Opened(Ok(set)) => {
            assert_eq!(set.documents.len(), 1);
            let document = &set.documents[0];
            assert_eq!(document.kind, Kind::Json);
            assert!(document.parsed.is_err());
            assert_eq!(document.text.as_deref(), Some("{\"a\":"));
        }
        _ => panic!("Invalid source must remain available for editing"),
    }
    send.send(Job {
        tab: 1,
        revision: 0,
        current: revision.clone(),
        task: Task::Open(directory.join("missing.json")),
    })
    .unwrap();
    assert!(matches!(
        receive.recv_timeout(Duration::from_secs(5)).unwrap().output,
        Output::Opened(Err(_))
    ));
    send.send(Job {
        tab: 1,
        revision: 0,
        current: revision,
        task: Task::Save(directory.clone(), "text".into()),
    })
    .unwrap();
    assert!(matches!(
        receive.recv_timeout(Duration::from_secs(5)).unwrap().output,
        Output::Saved(_, Err(_))
    ));
    fs::remove_file(path).unwrap();
    fs::remove_dir(directory).unwrap();
}

#[test]
fn worker_cancels_obsolete_parse_but_keeps_requested_save_snapshot() {
    let path = unique_path("xmljson-save");
    let (send, receive) = worker(|| {});
    let revision = Arc::new(AtomicU64::new(1));
    send.send(Job {
        tab: 1,
        revision: 0,
        current: revision.clone(),
        task: Task::Parse(Arc::from("[]"), Kind::Json),
    })
    .unwrap();
    send.send(Job {
        tab: 1,
        revision: 0,
        current: revision,
        task: Task::Save(path.clone(), "[1]".into()),
    })
    .unwrap();
    assert!(matches!(
        receive.recv_timeout(Duration::from_secs(5)).unwrap().output,
        Output::Saved(_, Ok(()))
    ));
    assert_eq!(fs::read_to_string(&path).unwrap(), "[1]");
    write_atomic(&path, "[2]").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "[2]");
    fs::remove_file(path).unwrap();
}

#[test]
fn worker_opens_extreme_lines_without_changing_the_source() {
    let directory = unique_path("xmljson-long");
    fs::create_dir(&directory).unwrap();
    let path = directory.join("long.json");
    let text = format!(r#"{{"same":1,"same":2,"data":"{}"}}"#, "é😀".repeat(20_000));
    fs::write(&path, &text).unwrap();
    let (send, receive) = worker(|| {});
    send.send(Job {
        tab: 1,
        revision: 0,
        current: Arc::new(AtomicU64::new(0)),
        task: Task::Open(path.clone()),
    })
    .unwrap();
    match receive.recv_timeout(Duration::from_secs(5)).unwrap().output {
        Output::Opened(Ok(set)) => {
            assert_eq!(set.documents.len(), 1);
            let document = &set.documents[0];
            assert_eq!(document.kind, Kind::Json);
            let content = document.text.as_deref().expect("source text");
            assert_eq!(content, text);
            let document = document.parsed.as_ref().expect("document parses");
            assert_eq!(
                document
                    .nodes
                    .iter()
                    .filter(|node| node.label.starts_with("same:"))
                    .count(),
                2
            );
        }
        _ => panic!("Extreme line must open with complete source"),
    }
    fs::remove_file(path).unwrap();
    fs::remove_dir(directory).unwrap();
}

#[test]
fn smoke_ranges_tabs_groups_debounce_decode_undo_and_save() {
    let ctx = egui::Context::default();
    let mut app = App::new(None);
    load(
        &mut app,
        0,
        r#"{"é":"😀","a":[{"x":1},{"x":2}],"auditData":"{\"k\":3}"}"#,
        Kind::Json,
    );
    let tab = &mut app.tabs[0];
    let document = tab.document.clone().unwrap();
    let id = document
        .nodes
        .iter()
        .position(|n| n.label == "x: 2")
        .unwrap();
    tab.tree.reveal(id, false).unwrap();
    tab.select_node(id);
    assert_eq!(tab.editor.selected_text(), r#""x":2"#);
    app.search_query = "x".into();
    app.find(false);
    assert_eq!(app.tabs[0].editor.selected_text(), "x");

    let second = app.new_tab();
    load(&mut app, second, "<r><a/><a>text</a></r>", Kind::Xml);
    app.tabs[second].editor.place_cursor(6);
    app.select_at_cursor(false);
    assert_eq!(app.tabs[second].editor.selected_text(), "<a/>");
    assert_eq!(app.tabs.len(), 2);

    app.active = 0;
    let before = app.tabs[0].parse_count;
    let now = Instant::now();
    for _ in 0..100 {
        let editor = &mut app.tabs[0].editor;
        let end = editor.len_chars();
        editor.replace(end..end, " ");
        assert_eq!(app.process_changes(now), Some(DEBOUNCE));
    }
    assert_eq!(
        app.tabs[0].parse_count, before,
        "no parsing during keystrokes"
    );
    assert!(!app.tabs[0].tree_current());
    app.process_changes(now + Duration::from_secs(1));
    wait(&mut app, current);
    assert_eq!(
        app.tabs[0].parse_count, 2,
        "100 edits coalesced to one parse"
    );

    let tab = &mut app.tabs[0];
    let document = tab.document.clone().unwrap();
    let id = document
        .nodes
        .iter()
        .position(|n| n.label.starts_with("auditData:"))
        .unwrap();
    tab.select_node(id);
    app.perform(Action::Decode, &ctx, None);
    wait(&mut app, |app| {
        app.tabs[0].editor.text().contains("\"k\": 3")
    });
    app.perform(Action::Undo, &ctx, None);
    assert!(app.tabs[0].editor.text().contains(r#"\"k\":3"#));
    app.perform(Action::Redo, &ctx, None);
    assert!(app.tabs[0].editor.text().contains("\"k\": 3"));

    let saved = unique_path("xmljson-smoke").with_extension("json");
    app.save_to(0, saved.clone());
    wait(&mut app, |app| !app.tabs[0].saving);
    assert!(!app.tabs[0].dirty);
    assert_eq!(
        fs::read_to_string(&saved).unwrap(),
        app.tabs[0].editor.text()
    );
    assert_eq!(
        app.tabs[0].title(),
        saved.file_name().unwrap().to_string_lossy()
    );
    fs::remove_file(&saved).unwrap();
}

#[test]
fn decode_selected_json_property_keeps_document_valid() {
    let ctx = egui::Context::default();
    let mut app = App::new(None);
    load(
        &mut app,
        0,
        r#"{"auditData":{"data":"{\"request\":{\"id\":1}}"}}"#,
        Kind::Json,
    );
    let id = app.tabs[0]
        .document
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .position(|node| node.label.starts_with("data:"))
        .unwrap();
    app.tabs[0].select_node(id);
    assert!(app.tabs[0].editor.selected_text().starts_with("\"data\":"));

    app.perform(Action::Decode, &ctx, None);
    wait(&mut app, |app| {
        app.tabs[0].editor.text().contains("\n  \"auditData\": {")
            && app.tabs[0].editor.text().contains("\"id\": 1")
    });
    let value: serde_json::Value = serde_json::from_str(&app.tabs[0].editor.text()).unwrap();
    assert_eq!(value["auditData"]["data"]["request"]["id"], 1);
}

#[test]
fn decode_without_selection_uses_the_whole_document() {
    let ctx = egui::Context::default();
    let mut app = App::new(None);
    load(
        &mut app,
        0,
        r#"{"auditData":{"data":"{\"request\":{\"id\":1}}"}}"#,
        Kind::Json,
    );
    app.tabs[0].editor.select_range(0, 0);

    app.perform(Action::Decode, &ctx, None);

    assert_ne!(app.tabs[0].status, "Select text first (Ctrl+E)");
    wait(&mut app, |app| {
        app.tabs[0].editor.text().contains("\n  \"auditData\": {")
            && app.tabs[0].editor.text().contains("\"id\": 1")
    });
    let value: serde_json::Value = serde_json::from_str(&app.tabs[0].editor.text()).unwrap();
    assert_eq!(value["auditData"]["data"]["request"]["id"], 1);
}

#[test]
fn decode_without_selection_structures_xml_document() {
    let ctx = egui::Context::default();
    let mut app = App::new(None);
    load(
        &mut app,
        0,
        "<auditData>&lt;r&gt;&lt;value&gt;1&lt;/value&gt;&lt;/r&gt;</auditData>",
        Kind::Xml,
    );
    app.tabs[0].editor.select_range(0, 0);

    app.perform(Action::Decode, &ctx, None);

    wait(&mut app, |app| {
        app.tabs[0].editor.text().contains("\n  <r>")
    });
    let text = app.tabs[0].editor.text();
    document::parse(Arc::from(text.as_str()), Kind::Xml, || false).unwrap();
    assert!(text.contains("<value>1</value>"));
}

#[test]
fn format_after_decoding_audit_data_reindents_the_edited_trace() {
    let mut screen = HoverSession::new();
    let mut app = App::new(None);
    load(
        &mut app,
        0,
        "<audit><auditData><RQ>postData:[&lt;?xml version=\"1.0\"?&gt;&lt;r&gt;&lt;id&gt;1&lt;/id&gt;&lt;/r&gt;]</RQ></auditData></audit>",
        Kind::Xml,
    );
    let format = |screen: &mut HoverSession, app: &mut App| {
        screen.frame(
            app,
            vec![egui::Event::Key {
                key: Key::I,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::CTRL | Modifiers::COMMAND,
            }],
        );
        wait(app, |app| {
            app.tabs[0].status.starts_with("Document formatted")
        });
    };
    format(&mut screen, &mut app);
    assert!(
        app.tabs[0]
            .editor
            .text()
            .contains("\n  <auditData>\n    <RQ>")
    );
    screen.click(&mut app, "Decode");
    wait(&mut app, |app| {
        app.tabs[0].editor.text().contains("<id>1</id>")
    });

    let editor = &mut app.tabs[0].editor;
    let decoded = editor.text();
    let expected = "<audit>\n  <auditData>\n    <RQ>postData:[<r>\n        <id>1</id>\n      </r>]</RQ>\n  </auditData>\n</audit>";
    assert_eq!(decoded, expected);
    let start = decoded.find("<r>").unwrap();
    let end = decoded.find("</r>").unwrap() + "</r>".len();
    editor.replace(start..end, "<r><id>2</id></r>");
    screen.frame(&mut app, vec![]);
    format(&mut screen, &mut app);
    assert_eq!(app.tabs[0].editor.text(), expected.replace(">1<", ">2<"));
}

#[test]
fn save_all_and_quit_saves_every_modified_tab_before_closing() {
    let ctx = egui::Context::default();
    let mut app = App::new(None);
    let paths: Vec<PathBuf> = (0..2)
        .map(|index| unique_path(&format!("xmljson-quit-{index}")).with_extension("json"))
        .collect();
    for (index, path) in paths.iter().enumerate() {
        if index > 0 {
            app.new_tab();
        }
        let tab = &mut app.tabs[index];
        tab.path = Some(path.clone());
        tab.editor.set_text(&format!("{{\"tab\":{index}}}"));
        tab.dirty = true;
    }
    app.save_all_and_quit(None);
    assert!(app.quit_after_save);
    app.quit_when_saved(&ctx);
    assert!(!app.closing, "waits for the saves to finish");
    wait(&mut app, |app| app.tabs.iter().all(|tab| !tab.saving));
    app.quit_when_saved(&ctx);
    assert!(app.closing);
    for (index, path) in paths.iter().enumerate() {
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            format!("{{\"tab\":{index}}}")
        );
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn update_checks_offer_newer_versions_and_respect_skipped_ones() {
    let mut app = App::new(None);
    let check = |app: &mut App, version: &str, manual: bool| {
        let (send, receive) = mpsc::channel();
        app.update_replies = Some(receive);
        send.send(UpdateCheck {
            result: Ok(Release {
                version: version.into(),
            }),
            manual,
        })
        .unwrap();
        app.poll_update_check();
        assert!(app.update_replies.is_none());
    };
    check(&mut app, "999.0.0", false);
    assert_eq!(app.update_available.as_ref().unwrap().version, "999.0.0");

    app.update_available = None;
    app.skipped_version = "999.0.0".into();
    check(&mut app, "999.0.0", false);
    assert!(
        app.update_available.is_none(),
        "skipped versions stay quiet"
    );
    check(&mut app, "999.0.0", true);
    assert!(
        app.update_available.is_some(),
        "a manual check shows it again"
    );
    assert_eq!(app.tabs[0].status, "Version 999.0.0 is available");

    check(&mut app, CURRENT_VERSION, true);
    assert!(app.update_available.is_none());
    assert!(
        app.tabs[0]
            .status
            .starts_with("You have the latest version")
    );

    let (send, receive) = mpsc::channel();
    app.update_replies = Some(receive);
    send.send(UpdateCheck {
        result: Err("offline".into()),
        manual: false,
    })
    .unwrap();
    let status = app.tabs[0].status.clone();
    app.poll_update_check();
    assert_eq!(app.tabs[0].status, status, "automatic failures are silent");
}

#[test]
fn parse_errors_are_kept_for_the_tree_hint_until_the_text_parses() {
    let mut app = App::new(None);
    app.tabs[0].editor.set_text("log line {\"a\":");
    app.parse(0, Some(Kind::Json));
    wait(&mut app, |app| app.tabs[0].parse_count == 1);
    assert!(app.tabs[0].parse_error.is_some());
    load(&mut app, 0, r#"{"a":1}"#, Kind::Json);
    assert!(app.tabs[0].parse_error.is_none());
}

#[test]
fn duplicate_xml_warning_disappears_when_the_duplicate_is_removed() {
    let mut app = App::new(None);
    let mut screen = HoverSession::new();
    let text = r#"<a xmlns="urn:test" xmlns="urn:test"/>"#;
    load(&mut app, 0, text, Kind::Xml);
    let warning = "Duplicate XML attributes: 1";
    screen.position(&mut app, warning);
    assert_eq!(app.tabs[0].editor.text(), text);
    load(&mut app, 0, r#"<a xmlns="urn:test"/>"#, Kind::Xml);
    assert!(find_text(&screen.frame(&mut app, vec![]), warning).is_none());
}

#[test]
fn decode_on_open_structures_the_file_without_marking_it_dirty() {
    let path = unique_path("xmljson-decode-on-open").with_extension("json");
    let original = r#"{"auditData":{"data":"{\"request\":{\"id\":1}}"}}"#;
    fs::write(&path, original).unwrap();
    let mut app = App::new(None);
    app.decode_on_open = true;
    app.open(path.clone());
    wait(&mut app, |app| {
        app.tabs[0].editor.text().contains("\"id\": 1")
    });
    app.process_changes(Instant::now());
    assert!(!app.tabs[0].dirty, "the file on disk is unchanged");
    assert!(app.tabs[0].status.starts_with("Decoded on open"));
    assert!(app.tabs[0].editor.undo());
    assert_eq!(app.tabs[0].editor.text(), original);
    fs::remove_file(path).unwrap();
}

#[test]
fn files_forwarded_from_another_instance_open_as_tabs() {
    let directory = unique_path("xmljson-single-instance");
    fs::create_dir(&directory).unwrap();
    let json_path = directory.join("first.json");
    let xml_path = directory.join("second.xml");
    fs::write(&json_path, r#"{"first":1}"#).unwrap();
    fs::write(&xml_path, "<second/>").unwrap();

    let ctx = egui::Context::default();
    let mut app = App::new(None);
    let (send, requests) = mpsc::channel();
    app.open_requests = Some(requests);
    send.send(vec![json_path.clone(), xml_path.clone()])
        .unwrap();
    app.receive_open_requests(&ctx);

    assert_eq!(app.tabs.len(), 2);
    wait(&mut app, |app| {
        app.tabs
            .iter()
            .all(|tab| tab.path.is_some() && tab.editor.editable)
    });
    assert_eq!(app.tabs[0].path.as_ref(), Some(&json_path));
    assert_eq!(app.tabs[1].path.as_ref(), Some(&xml_path));

    fs::remove_file(json_path).unwrap();
    fs::remove_file(xml_path).unwrap();
    fs::remove_dir(directory).unwrap();
}

#[test]
fn dirty_tabs_ask_before_closing_and_clean_tabs_close_directly() {
    let mut app = App::new(None);
    app.new_tab();
    let id = app.tabs[1].id;
    app.close_tab(id);
    assert_eq!(app.tabs.len(), 1);
    app.tabs[0].editor.replace(0..0, "{}");
    app.process_changes(Instant::now());
    app.close_tab(app.tabs[0].id);
    assert!(matches!(app.dialog, Some(Dialog::CloseTab(_))));
    app.remove_tab(0);
    assert_eq!(app.tabs.len(), 1, "a fresh tab replaces the last one");
}

#[test]
fn foldable_blocks_are_found_for_the_loaded_text_and_dropped_when_it_changes_shape() {
    let mut app = App::new(None);
    load(
        &mut app,
        0,
        "{\n  \"a\": {\n    \"b\": 1\n  }\n}",
        Kind::Json,
    );
    wait(&mut app, |app| app.tabs[0].editor.can_fold_all());
    app.tabs[0].editor.fold_all();
    assert!(app.tabs[0].editor.can_unfold_all());

    load(&mut app, 0, "<a>\n  <b>\n    <c/>\n  </b>\n</a>", Kind::Xml);
    wait(&mut app, |app| app.tabs[0].editor.can_fold_all());
    assert!(!app.tabs[0].editor.can_unfold_all());
}

fn find_text(output: &egui::FullOutput, wanted: &str) -> Option<Rect> {
    fn walk(shape: &egui::Shape, wanted: &str) -> Option<Rect> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == wanted => {
                Some(text.galley.rect.translate(text.pos.to_vec2()))
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| walk(shape, wanted)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|clipped| walk(&clipped.shape, wanted))
}

struct HoverSession {
    ctx: egui::Context,
    time: f64,
    width: f32,
}

impl HoverSession {
    fn new() -> Self {
        let ctx = egui::Context::default();
        ctx.set_os(egui::os::OperatingSystem::Windows);
        Self {
            ctx,
            time: 0.0,
            width: 1280.0,
        }
    }

    fn frame(&mut self, app: &mut App, events: Vec<egui::Event>) -> egui::FullOutput {
        self.time += 0.1;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(self.width, 800.0))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let mut output = self.ctx.run_ui(input, |ui| app.show(ui, None));
        output.textures_delta.clear();
        output
    }

    fn position(&mut self, app: &mut App, label: &str) -> Pos2 {
        for _ in 0..3 {
            self.frame(app, vec![]);
        }
        let output = self.frame(app, vec![]);
        find_text(&output, label)
            .unwrap_or_else(|| panic!("no control labelled {label:?}"))
            .center()
    }

    fn hover(&mut self, app: &mut App, label: &str) -> egui::FullOutput {
        let pos = self.position(app, label);
        self.frame(app, vec![egui::Event::PointerMoved(pos)]);
        for _ in 0..12 {
            self.frame(app, vec![]);
        }
        self.frame(app, vec![])
    }

    fn click(&mut self, app: &mut App, label: &str) {
        let pos = self.position(app, label);
        self.click_at(app, pos, egui::PointerButton::Primary);
    }

    fn click_at(
        &mut self,
        app: &mut App,
        pos: Pos2,
        button: egui::PointerButton,
    ) -> Vec<egui::OutputCommand> {
        let mut commands = vec![];
        for pressed in [true, false] {
            let output = self.frame(
                app,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
            commands.extend(output.platform_output.commands);
        }
        commands
    }

    fn dismiss_menu(&mut self, app: &mut App) {
        self.frame(
            app,
            vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
    }
}

#[test]
fn context_menu_formats_the_whole_document_after_a_plain_paste() {
    let mut screen = HoverSession::new();
    let mut app = App::new(None);
    let text = r#"{"a":1}"#;
    screen.frame(&mut app, vec![egui::Event::Paste(text.into())]);
    app.process_changes(Instant::now() + DEBOUNCE);
    wait(&mut app, current);
    assert_eq!(app.tabs[0].editor.text(), text);

    app.tabs[0].editor.select_range(2, 3);
    let pos = screen.position(&mut app, text);
    screen.click_at(&mut app, pos, egui::PointerButton::Secondary);
    screen.click(&mut app, "Format document");
    wait(&mut app, |app| app.tabs[0].editor.text() != text);
    assert_eq!(app.tabs[0].editor.text(), "{\n  \"a\": 1\n}");
    assert!(app.tabs[0].editor.undo());
    assert_eq!(app.tabs[0].editor.text(), text);
}

#[test]
fn format_on_paste_detects_whole_documents_but_leaves_fragments_alone() {
    let mut screen = HoverSession::new();
    let mut app = App::new(None);
    screen.click(&mut app, "Options");
    screen.click(&mut app, "Format on paste");
    screen.dismiss_menu(&mut app);
    let editor = screen
        .ctx
        .read_response(Id::unique(("editor", app.tabs[0].id)))
        .unwrap();
    screen.click_at(
        &mut app,
        editor.rect.center(),
        egui::PointerButton::Secondary,
    );
    screen.click(&mut app, "Paste");
    screen.frame(&mut app, vec![egui::Event::Paste("[1,2]".into())]);
    wait(&mut app, |app| app.tabs[0].editor.text().contains('\n'));
    assert_eq!(app.tabs[0].editor.text(), "[\n  1,\n  2\n]");
    assert!(app.tabs[0].dirty);
    assert!(app.tabs[0].editor.undo());
    assert_eq!(app.tabs[0].editor.text(), "[1,2]");

    app.tabs[0].editor.select_range(1, 2);
    screen.frame(&mut app, vec![egui::Event::Paste("[3,4]".into())]);
    app.process_changes(Instant::now() + DEBOUNCE);
    wait(&mut app, current);
    assert_eq!(app.tabs[0].editor.text(), "[[3,4],2]");

    app.tabs[0].editor.select_all();
    screen.frame(&mut app, vec![egui::Event::Paste("<r><a/></r>".into())]);
    wait(&mut app, |app| app.tabs[0].editor.text().contains('\n'));
    assert_eq!(app.tabs[0].editor.text(), "<r>\n  <a/>\n</r>");
    assert!(app.tabs[0].editor.undo());
    assert!(app.tabs[0].editor.undo());
    assert_eq!(app.tabs[0].editor.text(), "[[3,4],2]");
    let now = Instant::now();
    app.process_changes(now);
    app.process_changes(now + DEBOUNCE);
    wait(&mut app, |app| {
        current(app) || app.tabs[0].parse_error.is_some()
    });
    assert!(current(&app), "undo should restore the JSON tree");
}

#[test]
fn already_formatted_paste_needs_only_one_undo() {
    let mut screen = HoverSession::new();
    let mut app = App::new(None);
    app.apply_settings(Settings {
        format_on_paste: true,
        ..Settings::default()
    });
    app.persist_settings = false;
    screen.frame(&mut app, vec![egui::Event::Paste("<r/>".into())]);
    wait(&mut app, |app| {
        app.tabs[0].status.starts_with("Document formatted")
    });
    assert!(app.tabs[0].editor.undo());
    assert_eq!(app.tabs[0].editor.text(), "");
}

#[test]
fn format_on_paste_preserves_invalid_text_and_later_edits() {
    let mut screen = HoverSession::new();
    let mut app = App::new(None);
    app.format_on_paste = true;
    screen.frame(&mut app, vec![egui::Event::Paste("{bad}".into())]);
    wait(&mut app, |app| {
        app.tabs[0].status.starts_with("Formatting error")
    });
    assert_eq!(app.tabs[0].editor.text(), "{bad}");
    app.tabs[0].editor.select_all();
    screen.frame(&mut app, vec![egui::Event::Paste("[1]".into())]);
    app.tabs[0].editor.replace(1..2, "42");
    let now = Instant::now();
    app.process_changes(now);
    app.process_changes(now + DEBOUNCE);
    wait(&mut app, current);
    assert_eq!(app.tabs[0].editor.text(), "[42]");
}

#[test]
fn copy_path_targets_the_clicked_field_in_editor_and_tree() {
    let mut screen = HoverSession::new();
    let mut app = App::new(None);
    let text = "{\n  \"one\": 1,\n  \"two\": 2\n}";
    load(&mut app, 0, text, Kind::Json);
    app.tabs[0].editor.select_all();
    for (label, expected) in [
        ("  \"one\": 1,", "$.one"),
        ("two: 2", "$.two"),
        ("<room id=\"7\">", "/r/room/@id"),
    ] {
        if label.starts_with('<') {
            load(&mut app, 0, "<r><room id='7'/></r>", Kind::Xml);
        }
        let mut pos = screen.position(&mut app, label);
        if label.starts_with(' ') {
            let bounds = find_text(&screen.frame(&mut app, vec![]), label).unwrap();
            pos.x = bounds.right() - 1.2 * bounds.width() / label.len() as f32;
        }
        let selection = app.tabs[0].editor.selection();
        screen.click_at(&mut app, pos, egui::PointerButton::Secondary);
        let pos = screen.position(&mut app, "Copy Path");
        let commands = screen.click_at(&mut app, pos, egui::PointerButton::Primary);
        assert!(
            commands
                .iter()
                .any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(path) if path == expected))
        );
        assert_eq!(app.tabs[0].editor.selection(), selection);
        screen.frame(&mut app, vec![]);
    }
}

#[test]
fn copy_path_does_not_use_stale_offsets_after_editing() {
    let mut app = App::new(None);
    let mut screen = HoverSession::new();
    load(&mut app, 0, r#"{"a":1}"#, Kind::Json);
    let pos = screen.position(&mut app, r#"{"a":1}"#);
    screen.click_at(&mut app, pos, egui::PointerButton::Secondary);
    app.tabs[0].editor.replace(0..7, "{");
    let pos = screen.position(&mut app, "Copy Path");
    let commands = screen.click_at(&mut app, pos, egui::PointerButton::Primary);
    assert!(
        !commands
            .iter()
            .any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(_)))
    );
}

#[test]
fn tree_divider_restores_saved_width_even_when_starting_empty_or_narrow() {
    let mut screen = HoverSession::new();
    let mut app = App::new(None);
    app.apply_settings(Settings {
        tree_width: 720.0,
        ..Settings::default()
    });
    app.persist_settings = false;
    for (width, expected) in [(1280.0, 720.0), (480.0, 320.0), (1280.0, 720.0)] {
        screen.width = width;
        for _ in 0..3 {
            screen.frame(&mut app, vec![]);
        }
        let tree = screen
            .ctx
            .read_response(Id::unique(("tree", app.tabs[0].id)))
            .unwrap();
        assert!(
            (tree.rect.right() - expected).abs() <= 1.0,
            "{:?}",
            tree.rect
        );
        assert_eq!(app.tree_width, 720.0);
    }
}

#[test]
fn tree_divider_remembers_drag_within_limits() {
    let mut screen = HoverSession::new();
    screen.width = 1600.0;
    let mut app = App::new(None);
    load(&mut app, 0, "<root/>", Kind::Xml);
    for _ in 0..3 {
        screen.frame(&mut app, vec![]);
    }
    for (target, expected) in [(1500.0, 1200.0), (80.0, 160.0), (610.0, 610.0)] {
        let from = egui::pos2(app.tree_width - 2.0, 200.0);
        let to = egui::pos2(target, 200.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        screen.frame(
            &mut app,
            vec![egui::Event::PointerMoved(from), button(from, true)],
        );
        screen.frame(&mut app, vec![egui::Event::PointerMoved(to)]);
        screen.frame(&mut app, vec![button(to, false)]);
        screen.frame(&mut app, vec![]);
        assert_eq!(app.tree_width, expected);
    }
}

#[test]
fn menu_and_bottom_bar_tooltips_explain_commands_without_activating_them() {
    let mut screen = HoverSession::new();
    let mut app = App::new(None);
    load(&mut app, 0, "{\n  \"a\": 1\n}", Kind::Json);

    let output = screen.hover(&mut app, "New tab");
    assert!(find_text(&output, "Create an empty document in a new tab.").is_some());
    assert!(find_text(&output, "Shortcut: Ctrl+T").is_some());
    assert_eq!(app.tabs.len(), 1, "hovering does not activate the command");
    screen.click(&mut app, "New tab");
    assert_eq!(app.tabs.len(), 2, "the tooltip does not block clicking");
    app.active = 0;

    let output = screen.hover(&mut app, "Decode");
    assert!(find_text(&output, "No keyboard shortcut").is_some());
    assert!(find_text(&output, Action::Decode.description()).is_some());

    screen.click(&mut app, "Edit");
    let output = screen.hover(&mut app, "Fold");
    assert!(find_text(&output, Action::Fold.description()).is_some());
    assert!(find_text(&output, "Shortcut: Ctrl+Shift+[").is_some());
    assert!(!app.tabs[0].editor.can_unfold_all());
    screen.click(&mut app, "Fold");
    assert!(app.tabs[0].editor.can_unfold_all());
    screen.dismiss_menu(&mut app);

    app.search_visible = true;
    app.replace_visible = true;
    let output = screen.hover(&mut app, "Aa");
    assert!(find_text(&output, Action::ToggleCaseSensitive.description()).is_some());
    assert!(find_text(&output, "Shortcut: Alt+C").is_some());
    assert!(
        app.search_options.case_sensitive,
        "hovering does not toggle"
    );
    let output = screen.hover(&mut app, "ab");
    assert!(find_text(&output, "Shortcut: Alt+W").is_some());
    let output = screen.hover(&mut app, "Next");
    assert!(find_text(&output, "Shortcut: F3 / Enter (search field)").is_some());
    let output = screen.hover(&mut app, "Replace");
    assert!(find_text(&output, "Shortcut: Enter (replace field)").is_some());
    app.search_visible = false;
    app.replace_visible = false;

    screen.click(&mut app, "Edit");
    let output = screen.hover(&mut app, "Replace");
    assert!(find_text(&output, "Shortcut: Ctrl+Alt+F / Ctrl+H").is_some());
    screen.dismiss_menu(&mut app);

    screen.ctx.set_os(egui::os::OperatingSystem::Mac);
    screen.click(&mut app, "Edit");
    let output = screen.hover(&mut app, "Replace");
    assert!(
        find_text(&output, "Shortcut: Option+Cmd+F").is_some(),
        "macOS shows Cmd+Option+F, not Cmd+H (which hides the application)"
    );
}

#[test]
fn shared_shortcuts_keep_aliases_precedence_and_focus_rules() {
    let mut app = App::new(None);
    let command = Modifiers::CTRL | Modifiers::COMMAND;
    let command_shift = command | Modifiers::SHIFT;
    let press = |app: &App, key: Key, modifiers: Modifiers, focus: Option<&str>| {
        let ctx = egui::Context::default();
        let input = RawInput {
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        };
        let mut actions = vec![];
        ctx.run_ui(input, |ui| {
            if let Some(focus) = focus {
                ui.memory_mut(|memory| memory.request_focus(Id::unique(focus)));
            }
            actions = app.shortcuts(ui.ctx());
        })
        .textures_delta
        .clear();
        actions
    };
    for (key, modifiers, expected) in [
        (Key::S, command_shift, Action::SaveAs),
        (Key::S, command, Action::Save),
        (Key::F, command | Modifiers::ALT, Action::Replace),
        (Key::H, command, Action::Replace),
        (Key::Z, command_shift, Action::Redo),
        (Key::Y, command, Action::Redo),
        (Key::F3, Modifiers::SHIFT, Action::Previous),
        (Key::OpenCurlyBracket, command_shift, Action::Fold),
        (Key::CloseBracket, command_shift, Action::Unfold),
    ] {
        assert_eq!(press(&app, key, modifiers, None), vec![expected]);
    }
    for focus in [SEARCH_ID, REPLACE_ID] {
        assert!(press(&app, Key::OpenBracket, command_shift, Some(focus)).is_empty());
        assert!(press(&app, Key::Z, command, Some(focus)).is_empty());
        assert_eq!(
            press(&app, Key::F, command | Modifiers::ALT, Some(focus)),
            vec![Action::Replace]
        );
    }
    assert!(press(&app, Key::Escape, Modifiers::NONE, None).is_empty());
    assert!(
        press(&app, Key::W, Modifiers::ALT, None).is_empty(),
        "search options only toggle while the bar is open"
    );
    app.search_visible = true;
    assert_eq!(
        press(&app, Key::Escape, Modifiers::NONE, None),
        vec![Action::HideSearch]
    );
    assert_eq!(
        press(&app, Key::C, Modifiers::ALT, Some(SEARCH_ID)),
        vec![Action::ToggleCaseSensitive]
    );
    assert_eq!(
        press(&app, Key::W, Modifiers::ALT, None),
        vec![Action::ToggleWholeWord]
    );
    app.dialog = Some(Dialog::Quit);
    assert!(press(&app, Key::T, command, None).is_empty());
}

#[test]
fn plus_opens_an_active_empty_tab_even_when_the_tab_bar_overflows() {
    let mut screen = HoverSession::new();
    let mut app = App::new(None);
    let close = screen.position(&mut app, "×");
    let plus = screen.position(&mut app, "+");
    assert!(plus.x > close.x && plus.x < 2.0 * close.x);

    screen.width = 480.0;
    for _ in 0..8 {
        app.new_tab();
    }
    for (index, tab) in app.tabs.iter_mut().enumerate() {
        tab.untitled_name = format!("Document {index}");
    }
    app.active = 0;
    app.tabs[0].editor.replace(0..0, "{}");
    let count = app.tabs.len();
    screen.click(&mut app, "+");
    assert_eq!(app.tabs.len(), count + 1);
    assert_eq!(app.active, count);
    assert_eq!(app.tabs[count].editor.len_chars(), 0);
    assert_eq!(app.tabs[0].editor.len_chars(), 2);
    let new_tab = screen.position(&mut app, "Untitled");
    assert!(new_tab.x > 0.0 && new_tab.x < screen.position(&mut app, "+").x);
}

#[test]
fn middle_clicking_a_tab_closes_it_and_asks_first_when_it_has_changes() {
    let ctx = egui::Context::default();
    let mut app = App::new(Some(ctx.clone()));
    app.new_tab();
    app.tabs[0].editor.replace(0..0, "{}");
    app.process_changes(Instant::now());
    assert!(app.tabs[0].dirty);

    let frame = |app: &mut App, events: Vec<egui::Event>| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0))),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| app.show(ui, None));
        output.textures_delta.clear();
        output
    };
    let middle_click = |app: &mut App, label: &str| {
        for _ in 0..3 {
            frame(app, vec![]);
        }
        let output = frame(app, vec![]);
        let position = find_text(&output, label)
            .unwrap_or_else(|| panic!("no tab labelled {label:?}"))
            .center();
        let button = |pressed| egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Middle,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(app, vec![egui::Event::PointerMoved(position), button(true)]);
        frame(app, vec![button(false)]);
    };

    let clean = app.tabs[1].title();
    middle_click(&mut app, &clean);
    assert_eq!(app.tabs.len(), 1);
    assert!(app.dialog.is_none());

    let dirty = format!("{} *", app.tabs[0].title());
    middle_click(&mut app, &dirty);
    assert_eq!(app.tabs.len(), 1);
    assert!(matches!(app.dialog, Some(Dialog::CloseTab(_))));
}

#[test]
fn ctrl_f_fills_search_from_the_editor_and_alt_w_matches_whole_words() {
    let mut screen = HoverSession::new();
    let mut app = App::new(None);
    let text = "{\n  \"code\": \"ES\",\n  \"other\": \"ESP\",\n  \"note\": \"ES-AN\"\n}";
    load(&mut app, 0, text, Kind::Json);
    let key = |key, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let ctrl_f = || key(Key::F, Modifiers::CTRL | Modifiers::COMMAND);
    for _ in 0..3 {
        screen.frame(&mut app, vec![]);
    }

    app.tabs[0]
        .editor
        .place_cursor(text.find("code").unwrap() + 2);
    screen.frame(&mut app, vec![ctrl_f()]);
    assert!(app.search_visible);
    assert_eq!(app.search_query, "code", "the word at the caret");
    screen.frame(&mut app, vec![]);
    screen.frame(&mut app, vec![egui::Event::Text("ES".into())]);
    assert_eq!(app.search_query, "ES", "typing replaces the filled-in text");
    assert_eq!(app.tabs[0].editor.match_count(), 3);

    // Windows and macOS also send the Alt+W letter as text; it must not reach the field.
    screen.frame(
        &mut app,
        vec![key(Key::W, Modifiers::ALT), egui::Event::Text("w".into())],
    );
    assert!(app.search_options.whole_word);
    assert_eq!(app.search_query, "ES");
    screen.frame(&mut app, vec![]);
    assert_eq!(app.tabs[0].editor.match_count(), 2, "ESP is skipped");

    screen.click(&mut app, "ab");
    assert!(!app.search_options.whole_word);
    screen.frame(&mut app, vec![egui::Event::Text("P".into())]);
    assert_eq!(
        app.search_query, "ESP",
        "the field keeps focus after a toggle click"
    );

    screen.frame(&mut app, vec![ctrl_f()]);
    assert!(!app.search_visible, "Ctrl+F in the search field closes it");

    let start = text.find("ES-AN").unwrap();
    screen.frame(&mut app, vec![]);
    app.tabs[0].editor.select_range(start, start + 5);
    screen.frame(&mut app, vec![ctrl_f()]);
    assert!(app.search_visible);
    assert_eq!(app.search_query, "ES-AN", "the selected text");

    app.focus_editor = true;
    screen.frame(&mut app, vec![]);
    app.tabs[0].editor.select_range(0, start);
    screen.frame(&mut app, vec![ctrl_f()]);
    assert!(
        app.search_visible,
        "Ctrl+F from the editor keeps the bar open"
    );
    assert_eq!(
        app.search_query, "ES-AN",
        "multi-line selections are not copied"
    );
}

#[test]
fn replace_respects_case_option_and_marks_the_tab_dirty() {
    let mut app = App::new(None);
    load(&mut app, 0, r#"{"Name":"a","name":"b"}"#, Kind::Json);
    app.search_query = "NAME".into();
    app.replace_text = "id".into();
    app.replace(true);
    assert_eq!(app.tabs[0].status, "No matches found");
    app.search_options.case_sensitive = false;
    app.replace(true);
    assert_eq!(app.tabs[0].editor.text(), r#"{"id":"a","id":"b"}"#);
    assert_eq!(app.tabs[0].status, "Replaced 2 occurrence(s)");
    app.process_changes(Instant::now());
    assert!(app.tabs[0].dirty);
}

#[test]
fn renders_frames_headless() {
    let ctx = egui::Context::default();
    let mut app = App::new(Some(ctx.clone()));
    let mut text = String::from("<r>\n<!-- comment -->\n");
    for id in 0..1100 {
        text.push_str(&format!("  <e id=\"{id}\">&amp;</e>\n"));
    }
    text.push_str(&format!("<long>{}</long>\n</r>", "é".repeat(20_000)));
    load(&mut app, 0, &text, Kind::Xml);
    app.search_visible = true;
    app.search_query = "e".into();
    let input = || RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0))),
        ..Default::default()
    };
    let frame = |app: &mut App| {
        ctx.run_ui(input(), |ui| app.show(ui, None))
            .textures_delta
            .clear();
    };
    for _ in 0..3 {
        frame(&mut app);
    }
    let end = app.tabs[0].editor.len_chars();
    app.tabs[0].editor.select_range(end - 10, end);
    frame(&mut app);
    assert_eq!(app.title, "XML/JSON Viewer — Untitled");
    assert!(app.tabs[0].editor.match_count() > 1100);

    let search_rect = || ctx.read_response(Id::unique(SEARCH_ID)).unwrap().rect;
    let before = search_rect();
    app.replace_visible = true;
    for _ in 0..3 {
        frame(&mut app);
    }
    let replace = ctx.read_response(Id::unique(REPLACE_ID)).unwrap().rect;
    let after = search_rect();
    frame(&mut app);
    assert_eq!(search_rect(), after, "the panel size is stable");
    assert!(
        after.top() < before.top() - replace.height() / 2.0,
        "the search panel grows to fit the replace row"
    );
    assert!(replace.top() >= after.bottom());
}

#[test]
fn startup_plan_tries_hardware_before_software_even_after_an_interrupted_launch() {
    use StartupAttempt::*;
    let auto = RendererChoice::Auto;
    assert_eq!(
        startup_plan(auto, &[], true),
        [WgpuDx12, Glow, WgpuSoftware]
    );
    assert_eq!(
        startup_plan(auto, &[], false),
        [WgpuDefault, Glow, WgpuSoftware]
    );
    assert_eq!(
        startup_plan(auto, &["wgpu-dx12".into()], true),
        [Glow, WgpuSoftware]
    );
    assert_eq!(
        startup_plan(auto, &["glow".into()], true),
        [WgpuDx12, WgpuSoftware]
    );
    let failed = ["wgpu-dx12".into(), "glow".into()];
    assert_eq!(startup_plan(auto, &failed, true), [WgpuSoftware]);
    assert_eq!(
        startup_plan(RendererChoice::WgpuDx12, &failed, true),
        [WgpuDx12]
    );
    assert_eq!(startup_plan(RendererChoice::Glow, &failed, true), [Glow]);
    assert_eq!(
        startup_plan(RendererChoice::WgpuSoftware, &[], true),
        [WgpuSoftware]
    );
}

#[test]
fn startup_plan_cannot_select_a_cpu_during_the_automatic_gpu_attempt() {
    use eframe::wgpu::DeviceType::{Cpu, DiscreteGpu, IntegratedGpu, Other, VirtualGpu};
    for attempt in [StartupAttempt::WgpuDx12, StartupAttempt::WgpuDefault] {
        let hardware = attempt.adapter_policy(RendererChoice::Auto);
        assert!(hardware.rank(Cpu).is_none());
        assert!(hardware.rank(IntegratedGpu).is_some());
        assert!(hardware.rank(DiscreteGpu).is_some());
        assert!(hardware.rank(VirtualGpu).is_some());
        assert!(hardware.rank(Other).is_none());
    }
    let software = StartupAttempt::WgpuSoftware.adapter_policy(RendererChoice::Auto);
    assert!(software.rank(Cpu).is_some());
    assert!(software.rank(IntegratedGpu).is_none());
    assert!(software.rank(DiscreteGpu).is_none());
    let forced = StartupAttempt::WgpuDx12.adapter_policy(RendererChoice::WgpuDx12);
    assert!(forced.rank(DiscreteGpu).unwrap() < forced.rank(Cpu).unwrap());
}

#[test]
fn automatic_opengl_fallback_requires_hardware_acceleration() {
    let icon = eframe::egui::IconData::default();
    let automatic = native_options(icon.clone(), StartupAttempt::Glow, RendererChoice::Auto);
    assert_eq!(
        automatic.glow_options.hardware_acceleration,
        eframe::egui_glow::HardwareAcceleration::Required
    );
    let explicit = native_options(icon, StartupAttempt::Glow, RendererChoice::Glow);
    assert_eq!(
        explicit.glow_options.hardware_acceleration,
        eframe::egui_glow::HardwareAcceleration::Preferred
    );
}

fn write_zip(path: &Path, files: &[(&str, &[u8])]) {
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    let file = fs::File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    for (name, bytes) in files {
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file(*name, options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn opening_a_zip_creates_a_tab_per_text_file() {
    let directory = unique_path("xmljson-zip");
    fs::create_dir(&directory).unwrap();
    let path = directory.join("sample.zip");
    write_zip(
        &path,
        &[
            ("nested/a.xml", b"<root/>"),
            ("b.json", br#"{"n":1}"#),
            ("bad.bin", &[0, 255, 254]),
        ],
    );

    let mut app = App::new(None);
    app.open(path.clone());
    wait(&mut app, |app| matches!(app.dialog, Some(Dialog::Zip(_))));
    match &app.dialog {
        Some(Dialog::Zip(prompt)) => {
            assert_eq!(prompt.names, ["nested/a.xml", "b.json"]);
            assert!(prompt.skipped > 0);
        }
        _ => panic!("zip should ask before opening"),
    }
    assert_eq!(app.tabs.len(), 1);
    assert_eq!(app.tabs[0].editor.len_chars(), 0);
    app.dialog = None;
    assert_eq!(app.tabs.len(), 1);

    app.open(path);
    wait(&mut app, |app| matches!(app.dialog, Some(Dialog::Zip(_))));
    if let Some(Dialog::Zip(prompt)) = &mut app.dialog {
        prompt.selected[1] = true;
    }
    app.open_confirmed_zip(false);
    wait(&mut app, |app| {
        app.tabs.len() == 1 && app.tabs[0].editor.editable && app.tabs[0].tree_current()
    });
    assert_eq!(app.tabs[0].title(), "b.json");
    assert!(app.tabs[0].path.is_none());

    let mut app = App::new(None);
    app.open(directory.join("sample.zip"));
    wait(&mut app, |app| matches!(app.dialog, Some(Dialog::Zip(_))));
    app.open_confirmed_zip(true);
    wait(&mut app, |app| {
        app.tabs.len() == 2
            && app
                .tabs
                .iter()
                .all(|tab| tab.editor.editable && tab.tree_current())
    });
    let titles: Vec<_> = app.tabs.iter().map(|tab| tab.title()).collect();
    assert!(titles.iter().any(|title| title == "nested/a.xml"));
    assert!(titles.iter().any(|title| title == "b.json"));
    assert!(app.tabs.iter().all(|tab| tab.path.is_none() && !tab.dirty));
    assert!(app.tabs.iter().any(|tab| tab.status.contains("Skipped")));
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn decode_on_open_applies_to_files_inside_a_zip() {
    let directory = unique_path("xmljson-zip-decode");
    fs::create_dir(&directory).unwrap();
    let path = directory.join("sample.zip");
    let original = r#"{"auditData":{"data":"{\"request\":{\"id\":1}}"}}"#;
    write_zip(&path, &[("wrapped.json", original.as_bytes())]);

    let mut app = App::new(None);
    app.decode_on_open = true;
    app.open(path);
    wait(&mut app, |app| matches!(app.dialog, Some(Dialog::Zip(_))));
    app.open_confirmed_zip(true);
    wait(&mut app, |app| {
        app.tabs[0].editor.text().contains("\"id\": 1")
    });
    assert!(
        !app.tabs[0].dirty,
        "the zip on disk is unchanged, as with regular files"
    );
    assert!(app.tabs[0].path.is_none());
    assert_eq!(app.tabs[0].title(), "wrapped.json");
    assert!(app.tabs[0].editor.undo());
    assert_eq!(app.tabs[0].editor.text(), original);
    fs::remove_dir_all(directory).unwrap();
}
