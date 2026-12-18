use super::*;
use crate::quick_panel::Edit;

const A: &str = "11111111111111111111111111111111";
const B: &str = "22222222222222222222222222222222";

fn grid(x: u32) -> Place {
    Place::Grid {
        workspace: 1,
        group: None,
        x,
        y: 0,
    }
}

fn file(name: &str) -> Target {
    Target::File {
        path: std::env::temp_dir()
            .join(name)
            .to_string_lossy()
            .into_owned(),
    }
}

fn add(layout: &Layout, target: Target, title: &str, place: Place) -> Layout {
    edit(
        layout,
        Edit::Add {
            selection: 0,
            title: title.into(),
            place,
            duplicate: false,
        },
        Some(target),
    )
}

fn edit(layout: &Layout, edit: Edit, target: Option<Target>) -> Layout {
    layout.edit(layout.revision, edit, target).unwrap().0
}

#[test]
fn a_batch_of_bindings_is_one_edit_that_stays_on_its_device_and_goes_back_as_one() {
    let url = "https://one.example";
    let local = add(&Layout::default(), file("a.txt"), "One", grid(0));
    let local = add(&local, file("b.txt"), "Two", grid(1));
    let local = add(
        &local,
        Target::from_url(url).unwrap(),
        "Site",
        Place::Dock { index: 0 },
    );
    let local = edit(
        &local,
        Edit::ShareUrl {
            id: 3,
            url: Some(url.into()),
        },
        None,
    );
    let wire = PortableLayout::project(&local, A).unwrap();
    let remote = wire.into_local(&Layout::default(), B, None).unwrap();

    // This device opens none of them. The site waits for a review that could
    // bind it, so it is not one a search is for.
    assert_eq!(
        remote
            .unbound()
            .map(|card| card.id)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(remote.sync.is_pending(3));
    assert!(!remote.unbound().any(|card| card.id == 3));
    assert_eq!(remote.shared_target(2), Some(SharedTarget::File));

    let site = Target::from_url(url).unwrap();
    assert_eq!(
        remote.rebind_batch(remote.revision, []).unwrap_err(),
        LayoutError::Invalid
    );
    assert_eq!(
        remote
            .rebind_batch(remote.revision - 1, [(1, file("x.txt"))])
            .unwrap_err(),
        LayoutError::Conflict
    );
    for bindings in [
        vec![(99, file("x.txt"))],
        vec![(1, file("x.txt")), (1, file("y.txt"))],
        vec![(1, file("x.txt")), (99, file("y.txt"))],
    ] {
        assert_eq!(
            remote
                .rebind_batch(remote.revision, bindings)
                .unwrap_err(),
            LayoutError::Invalid
        );
    }

    let (bound, focus) = remote
        .rebind_batch(
            remote.revision,
            [(2, file("y.txt")), (1, file("x.txt")), (3, site.clone())],
        )
        .unwrap();
    assert_eq!((focus, bound.revision), (Some(2), remote.revision + 1));
    assert_eq!(bound.unbound().count(), 0);
    assert_eq!(bound.launch_target(1), Ok(&file("x.txt")));
    assert_eq!(bound.launch_target(2), Ok(&file("y.txt")));
    // Choosing a target settles the review the site was waiting for.
    assert!(!bound.sync.is_pending(3));
    assert_eq!(bound.launch_target(3), Ok(&site));
    assert_eq!(bound.cards, remote.cards);

    // What other devices get does not change: a binding is this device's own.
    assert_eq!(
        PortableLayout::project(&bound, B).unwrap(),
        PortableLayout::project(&remote, B).unwrap()
    );

    // One step takes the whole batch back, with the shared bookkeeping as it
    // was. It returns to the first card that had been given another target.
    let (restored, focus) = bound.restored(&remote).unwrap();
    assert_eq!(focus, Some(1));
    assert_eq!(
        restored.unbound().map(|card| card.id).collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(restored.sync.is_pending(3));
    assert_eq!(restored.sync.ids, bound.sync.ids);
    assert_eq!(restored.bindings, remote.bindings);

    // Binding is allowed under a lock, as a single rebinding is.
    let locked = edit(&bound, Edit::Lock { locked: true }, None);
    let (still_locked, _) = locked
        .rebind_batch(locked.revision, [(1, file("z.txt"))])
        .unwrap();
    assert_eq!(still_locked.launch_target(1), Ok(&file("z.txt")));
    assert!(still_locked.locked);
}

#[test]
fn projection_keeps_only_shared_targets_and_safe_titles() {
    let private_file = file("private-product-plan.txt");
    let path = private_file.path().unwrap();
    let local = add(&Layout::default(), private_file.clone(), path, grid(0));
    let url = "https://user:password@example.test/private?token=123#secret";
    let local = add(&local, Target::from_url(url).unwrap(), url, grid(1));
    let dirty = [
        "https://user@example.test/private",
        "https://@example.test/private",
        "https://example.test/private?",
        "https://example.test/private#",
        "file:///secret",
    ];
    for url in dirty {
        assert_eq!(
            local
                .edit(
                    local.revision,
                    Edit::ShareUrl {
                        id: 2,
                        url: Some(url.into())
                    },
                    None
                )
                .unwrap_err(),
            LayoutError::InvalidTarget
        );
    }
    let local = edit(
        &local,
        Edit::ShareUrl {
            id: 2,
            url: Some("https://example.test/public".into()),
        },
        None,
    );
    let wire = PortableLayout::project(&local, A).unwrap();
    wire.validate().unwrap();
    let json = serde_json::to_string(&wire).unwrap();
    for private in [
        "path",
        "private-product-plan",
        "password",
        "token=",
        "secret",
        "bindings",
        "locked",
    ] {
        assert!(!json.contains(private), "{private} leaked");
    }
    assert!(json.contains("https://example.test/public"));
    assert_eq!(
        wire.into_local(&local, A, None).unwrap().cards[0].title,
        path
    );
    assert_eq!(
        local.launch_target(2).unwrap(),
        &Target::from_url(url).unwrap()
    );
}

#[test]
fn device_bindings_survive_shared_moves_and_deletion() {
    let local = add(&Layout::default(), file("a.txt"), "One", grid(0));
    let base = PortableLayout::project(&local, A).unwrap();
    let remote = base.into_local(&Layout::default(), B, None).unwrap();
    assert_eq!(remote.launch_target(1), Err(LayoutError::InvalidTarget));
    let remote = edit(
        &remote,
        Edit::Rebind {
            id: 1,
            selection: 0,
        },
        Some(file("b.txt")),
    );
    assert_eq!(PortableLayout::project(&remote, B).unwrap(), base);
    let local = edit(
        &local,
        Edit::Move {
            id: 1,
            place: Place::Dock { index: 0 },
        },
        None,
    );
    let moved = PortableLayout::project(&local, A).unwrap();
    let remote = moved.into_local(&remote, B, None).unwrap();
    assert_eq!(remote.cards[0].place, Place::Dock { index: 0 });
    assert_eq!(remote.launch_target(1).unwrap(), &file("b.txt"));
    let remote = PortableLayout::default()
        .into_local(&remote, B, None)
        .unwrap();
    assert!(remote.cards.is_empty());
    let remote = moved.into_local(&remote, B, None).unwrap();
    assert_eq!(remote.launch_target(1).unwrap(), &file("b.txt"));

    let remote = add(&remote, file("another.txt"), "Another", grid(0));
    let remote = edit(&remote, Edit::Remove { id: 1 }, None);
    let remote = edit(&remote, Edit::Remove { id: 2 }, None);
    let remote = moved.into_local(&remote, B, None).unwrap();
    assert_eq!(remote.launch_target(1).unwrap(), &file("b.txt"));
}

#[test]
fn shared_target_change_requires_confirmation_and_keeps_previous_binding() {
    let original = Target::from_url("https://example.test/original").unwrap();
    let local = add(&Layout::default(), original.clone(), "Web", grid(0));
    let published = edit(
        &local,
        Edit::ShareUrl {
            id: 1,
            url: Some("https://example.test/other".into()),
        },
        None,
    );
    let remote = PortableLayout::project(&published, A)
        .unwrap()
        .into_local(&local, A, None)
        .unwrap();
    assert_eq!(remote.launch_target(1), Err(LayoutError::TargetPending));
    let remote = remote.approve_shared_target(1, None).unwrap();
    assert_eq!(
        remote.launch_target(1).unwrap(),
        &Target::from_url("https://example.test/other").unwrap()
    );
    let remote = edit(&remote, Edit::RestoreBinding { id: 1 }, None);
    assert_eq!(remote.launch_target(1).unwrap(), &original);
    assert_eq!(
        PortableLayout::project(&remote, A).unwrap(),
        PortableLayout::project(&published, A).unwrap()
    );

    let target = SharedTarget::Application {
        app_id: Some("Microsoft.Calculator_8wekyb3d8bbwe!App".into()),
    };
    let path = super::super::shell_app_path("Microsoft.Calculator_8wekyb3d8bbwe!App");
    assert!(target.resolve_application([path.as_str()]).is_some());
    assert!(
        target
            .resolve_application([path.as_str(), path.as_str()])
            .is_none()
    );
    assert!(
        target
            .resolve_application(["Microsoft.Calculator_8wekyb3d8bbwe!App"])
            .is_none()
    );
}

#[test]
fn merge_combines_independent_edits_and_previews_layout_collisions() {
    let first = add(&Layout::default(), file("a.txt"), "First", grid(0));
    let base_local = add(&first, file("b.txt"), "Second", grid(1));
    let base = PortableLayout::project(&base_local, A).unwrap();
    let local = edit(
        &base_local,
        Edit::Rename {
            id: 1,
            title: "New name".into(),
        },
        None,
    );
    let remote = edit(
        &base_local,
        Edit::Move {
            id: 1,
            place: grid(2),
        },
        None,
    );
    let local = PortableLayout::project(&local, A).unwrap();
    let remote = PortableLayout::project(&remote, A).unwrap();
    let merged = merge(&base, &local, &remote, &BTreeMap::new())
        .layout
        .unwrap();
    let id = format!("{A}-1");
    assert_eq!(merged.cards[&id].title, "New name");
    assert!(matches!(
        merged.cards[&id].place,
        SharedPlace::Grid { x: 2, .. }
    ));

    let local = edit(
        &base_local,
        Edit::Move {
            id: 2,
            place: grid(2),
        },
        None,
    );
    let local = PortableLayout::project(&local, A).unwrap();
    let conflict = merge(&base, &local, &remote, &BTreeMap::new());
    assert!(matches!(
        conflict.conflicts.as_slice(),
        [Conflict {
            field: Field::Geometry,
            ..
        }]
    ));
    assert!(conflict.layout.is_none());
    let choices = BTreeMap::from([(conflict.conflicts[0].key.clone(), Choice::Remote)]);
    assert_eq!(
        merge(&base, &local, &remote, &choices).layout.unwrap(),
        remote
    );

    let local = edit(&base_local, Edit::Remove { id: 1 }, None);
    let local = PortableLayout::project(&local, A).unwrap();
    let conflict = merge(&base, &local, &remote, &BTreeMap::new());
    assert!(matches!(
        conflict.conflicts.as_slice(),
        [Conflict {
            field: Field::Card,
            ..
        }]
    ));
}

#[test]
fn choosing_geometry_keeps_unrelated_deletion_move_and_addition() {
    let mut layout = Layout::default();
    for (x, title) in ["A", "B", "Deleted", "Moved"].into_iter().enumerate() {
        layout = add(&layout, file(title), title, grid(x as u32));
    }
    let base = PortableLayout::project(&layout, A).unwrap();
    let id = |id| format!("{A}-{id}");
    let place = |x| SharedPlace::Grid {
        group: None,
        x,
        y: 0,
    };
    let mut local = base.clone();
    local.cards.get_mut(&id(1)).unwrap().place = place(4);
    let mut remote = base.clone();
    remote.cards.get_mut(&id(2)).unwrap().place = place(4);
    remote.cards.remove(&id(3));
    remote.cards.get_mut(&id(4)).unwrap().place = place(5);
    let extra = format!("{B}-1");
    remote.cards.insert(
        extra.clone(),
        SharedCard {
            title: "Added".into(),
            place: place(6),
            ..remote.cards[&id(1)].clone()
        },
    );

    let choices = BTreeMap::from([("geometry:layout".into(), Choice::Local)]);
    let merged = merge(&base, &local, &remote, &choices).layout.unwrap();
    assert_eq!(merged.cards[&id(1)].place, place(4));
    assert_eq!(merged.cards[&id(2)].place, place(1));
    assert!(!merged.cards.contains_key(&id(3)));
    assert_eq!(merged.cards[&id(4)].place, place(5));
    assert_eq!(merged.cards[&extra].place, place(6));
    merged.validate().unwrap();
}

#[test]
fn geometry_relocates_a_displaced_addition_and_an_orphaned_card() {
    let local = add(&Layout::default(), file("a.txt"), "A", grid(0));
    let remote = add(&Layout::default(), file("b.txt"), "B", grid(0));
    let local = PortableLayout::project(&local, A).unwrap();
    let remote = PortableLayout::project(&remote, B).unwrap();
    let local_id = format!("{A}-1");
    let remote_id = format!("{B}-1");
    let choices = BTreeMap::from([("geometry:layout".into(), Choice::Local)]);
    let merged = merge(&PortableLayout::default(), &local, &remote, &choices)
        .layout
        .unwrap();
    assert_eq!(merged.cards.len(), 2);
    assert_eq!(merged.cards[&local_id].place, local.cards[&local_id].place);
    assert_ne!(
        merged.cards[&remote_id].place,
        remote.cards[&remote_id].place
    );

    let group_id = format!("{A}-2");
    let mut base = PortableLayout::default();
    base.groups.insert(
        group_id.clone(),
        SharedGroup {
            title: "Group".into(),
            rect: Rect {
                x: 0,
                y: 0,
                w: 1,
                h: 2,
            },
            display_mode: DisplayMode::Expanded,
        },
    );
    let mut remote = base.clone();
    let mut card = merged.cards[&remote_id].clone();
    card.place = SharedPlace::Grid {
        group: Some(group_id),
        x: 0,
        y: 0,
    };
    remote.cards.insert(remote_id.clone(), card);
    let merged = merge(&base, &PortableLayout::default(), &remote, &choices)
        .layout
        .unwrap();
    assert!(merged.groups.is_empty());
    assert!(matches!(
        merged.cards[&remote_id].place,
        SharedPlace::Grid { group: None, .. }
    ));
    merged.validate().unwrap();
}

#[test]
fn impossible_geometry_keeps_the_plan_uncommittable() {
    let group = SharedGroup {
        title: "Full board".into(),
        rect: Rect {
            x: 0,
            y: 0,
            w: super::super::MAX_COLUMNS,
            h: super::super::MAX_ROWS,
        },
        display_mode: DisplayMode::Expanded,
    };
    let mut local = PortableLayout::default();
    let mut remote = PortableLayout::default();
    local.groups.insert(format!("{A}-1"), group.clone());
    remote.groups.insert(format!("{B}-1"), group);
    let choices = BTreeMap::from([("geometry:layout".into(), Choice::Local)]);
    let plan = merge(&PortableLayout::default(), &local, &remote, &choices);
    assert!(plan.layout.is_none());
    assert_eq!(plan.conflicts.len(), 1);
    assert_eq!(plan.conflicts[0].local, serde_json::Value::Bool(false));
    assert_eq!(plan.conflicts[0].remote, serde_json::Value::Bool(false));
}

#[test]
fn same_device_counters_do_not_collide_and_dock_order_changes_conflict() {
    let left = add(
        &Layout::default(),
        file("a.txt"),
        "A",
        Place::Dock { index: 0 },
    );
    let right = add(
        &Layout::default(),
        file("b.txt"),
        "B",
        Place::Dock { index: 0 },
    );
    let left = PortableLayout::project(&left, A).unwrap();
    let right = PortableLayout::project(&right, B).unwrap();
    let both = merge(&PortableLayout::default(), &left, &right, &BTreeMap::new())
        .layout
        .unwrap();
    assert_eq!(both.cards.len(), 2);
    assert_eq!(both.dock.len(), 2);
    both.validate().unwrap();

    let third = add(
        &Layout::default(),
        file("c.txt"),
        "C",
        Place::Dock { index: 0 },
    );
    let third = PortableLayout::project(&third, "33333333333333333333333333333333").unwrap();
    let base = merge(&PortableLayout::default(), &both, &third, &BTreeMap::new())
        .layout
        .unwrap();
    let mut left = base.clone();
    let mut right = base.clone();
    left.dock.swap(0, 1);
    right.dock.swap(1, 2);
    let conflict = merge(&base, &left, &right, &BTreeMap::new());
    assert!(matches!(
        conflict.conflicts.as_slice(),
        [Conflict {
            field: Field::Dock,
            ..
        }]
    ));
}

fn cell(x: u32, y: u32) -> Place {
    Place::Grid {
        workspace: 1,
        group: None,
        x,
        y,
    }
}

fn inside(group: u32, x: u32, y: u32) -> Place {
    Place::Grid {
        workspace: 1,
        group: Some(group),
        x,
        y,
    }
}

fn shared(place: &Place) -> SharedPlace {
    match place {
        Place::Dock { .. } => SharedPlace::Dock,
        Place::Grid { group, x, y, .. } => SharedPlace::Grid {
            group: group.map(|id| format!("{A}-{id}")),
            x: *x,
            y: *y,
        },
    }
}

fn area(title: &str, rect: Rect) -> Layout {
    Layout::default()
        .edit(
            0,
            Edit::CreateGroup {
                workspace: 1,
                title: title.into(),
                rect: Some(rect),
            },
            None,
        )
        .unwrap()
        .0
}

fn folder(title: &str, members: &[u32]) -> Layout {
    let layout = members.iter().fold(Layout::default(), |layout, id| {
        add(&layout, file(&format!("{id}.txt")), "Member", cell(*id, 0))
    });
    layout
        .edit(
            layout.revision,
            Edit::CreateFolder {
                workspace: 1,
                title: title.into(),
                mode: DisplayMode::Large,
                rect: Rect {
                    x: 0,
                    y: 2,
                    w: 2,
                    h: 2,
                },
                members: members.to_vec(),
            },
            None,
        )
        .unwrap()
        .0
}

fn project(layout: &Layout, device: &str) -> PortableLayout {
    PortableLayout::project(layout, device).unwrap()
}

#[test]
fn a_groups_mode_travels_and_snapshots_saved_without_one_are_areas() {
    let local = area("Tools", Rect { x: 0, y: 0, w: 3, h: 3 });
    let local = add(&local, file("a.txt"), "A", inside(1, 0, 0));
    let local = add(&local, file("b.txt"), "B", inside(1, 1, 0));
    let id = format!("{A}-1");
    // What a device running before folders wrote.
    let mut saved = serde_json::to_value(project(&local, A)).unwrap();
    for group in saved["groups"].as_object_mut().unwrap().values_mut() {
        group.as_object_mut().unwrap().remove("display_mode");
    }
    let saved: PortableLayout = serde_json::from_value(saved).unwrap();
    saved.validate().unwrap();
    assert_eq!(saved.groups[&id].display_mode, DisplayMode::Expanded);
    let remote = saved.into_local(&Layout::default(), B, None).unwrap();
    assert_eq!(remote.groups[0].display_mode, DisplayMode::Expanded);

    let folded = edit(
        &local,
        Edit::SetGroupMode {
            id: 1,
            mode: DisplayMode::Large,
            rect: Rect { x: 0, y: 0, w: 2, h: 2 },
        },
        None,
    );
    let wire = project(&folded, A);
    wire.validate().unwrap();
    assert_eq!(wire.groups[&id].display_mode, DisplayMode::Large);
    assert_eq!(wire.cards[&format!("{A}-2")].place, shared(&inside(1, 0, 0)));
    assert!(serde_json::to_string(&wire).unwrap().contains(r#""display_mode":"large""#));
    let remote = edit(
        &remote,
        Edit::Rebind {
            id: 2,
            selection: 0,
        },
        Some(file("a.txt")),
    );
    let remote = wire.into_local(&remote, B, None).unwrap();
    assert_eq!(remote.groups[0].display_mode, DisplayMode::Large);
    assert_eq!(remote.launch_target(2), Ok(&file("a.txt")));
    assert_eq!(remote.launch_target(3), Err(LayoutError::InvalidTarget));
}

#[test]
fn folding_on_one_device_keeps_what_another_added_to_the_same_area() {
    let base_local = area("Tools", Rect { x: 0, y: 0, w: 3, h: 3 });
    let base_local = add(&add(&base_local, file("a.txt"), "A", inside(1, 0, 0)),
        file("b.txt"), "B", inside(1, 1, 0));
    let base = project(&base_local, A);
    let local = project(
        &edit(&base_local, Edit::SetGroupMode {
            id: 1, mode: DisplayMode::Compact, rect: Rect { x: 0, y: 0, w: 1, h: 1 },
        }, None),
        A,
    );
    // The other device still sees an area and puts its shortcut on a second row.
    let remote = base.into_local(&Layout::default(), B, None).unwrap();
    let remote = add(&remote, file("c.txt"), "C", inside(1, 0, 1));
    let remote = project(&remote, B);

    let plan = merge(&base, &local, &remote, &BTreeMap::new());
    assert!(plan.conflicts.is_empty());
    let merged = plan.layout.unwrap();
    let group = format!("{A}-1");
    assert_eq!(merged.groups[&group].display_mode, DisplayMode::Compact);
    assert_eq!(merged.cards[&format!("{B}-4")].place, shared(&inside(1, 2, 0)));
    merged.validate().unwrap();
}

#[test]
fn members_added_to_a_folder_on_two_devices_both_stay() {
    let base_local = folder("Tools", &[1, 2]);
    let base = project(&base_local, A);
    let local = project(&add(&base_local, file("c.txt"), "C", inside(3, 2, 0)), A);
    let remote = base.into_local(&Layout::default(), B, None).unwrap();
    let group = remote.groups[0].id;
    let remote = project(&add(&remote, file("d.txt"), "D", inside(group, 2, 0)), B);

    let plan = merge(&base, &local, &remote, &BTreeMap::new());
    assert!(plan.conflicts.is_empty(), "{:?}", plan.conflicts);
    let merged = plan.layout.unwrap();
    assert_eq!(merged.groups[&format!("{A}-3")].display_mode, DisplayMode::Large);
    assert_eq!(merged.cards[&format!("{A}-4")].place, shared(&inside(3, 2, 0)));
    assert_eq!(merged.cards[&format!("{B}-4")].place, shared(&inside(3, 3, 0)));
    merged.validate().unwrap();
}

#[test]
fn expanding_on_one_device_lays_out_what_another_appended() {
    let base_local = folder("Tools", &[1]);
    let base = project(&base_local, A);
    let local = project(&edit(&base_local, Edit::SetGroupMode {
        id: 2, mode: DisplayMode::Expanded, rect: Rect { x: 0, y: 0, w: 2, h: 3 },
    }, None), A);
    let remote = base.into_local(&Layout::default(), B, None).unwrap();
    let group = remote.groups[0].id;
    let remote = add(&remote, file("c.txt"), "C", inside(group, 1, 0));
    let remote = project(&add(&remote, file("d.txt"), "D", inside(group, 2, 0)), B);

    // A row of three does not fit two columns: the group is laid out again, and
    // nobody is moved out of it.
    let merged = merge(&base, &local, &remote, &BTreeMap::new()).layout.unwrap();
    assert_eq!(merged.groups[&format!("{A}-2")].rect, Rect { x: 0, y: 0, w: 2, h: 3 });
    assert_eq!(merged.cards[&format!("{A}-1")].place, shared(&inside(2, 0, 0)));
    assert_eq!(merged.cards[&format!("{B}-3")].place, shared(&inside(2, 1, 0)));
    assert_eq!(merged.cards[&format!("{B}-4")].place, shared(&inside(2, 0, 1)));
    merged.validate().unwrap();

    // With a single cell there is no way to keep them inside. That is a
    // placement to decide on, and either side can give way.
    let local = project(&edit(&base_local, Edit::SetGroupMode {
        id: 2, mode: DisplayMode::Expanded, rect: Rect { x: 0, y: 0, w: 1, h: 1 },
    }, None), A);
    let plan = merge(&base, &local, &remote, &BTreeMap::new());
    assert!(matches!(plan.conflicts.as_slice(),
        [Conflict { field: Field::Geometry, local: serde_json::Value::Bool(true), remote: serde_json::Value::Bool(true), .. }]));
    let choices = BTreeMap::from([("geometry:layout".to_owned(), Choice::Local)]);
    let merged = merge(&base, &local, &remote, &choices).layout.unwrap();
    assert_eq!(merged.cards[&format!("{A}-1")].place, shared(&inside(2, 0, 0)));
    assert_eq!(merged.cards[&format!("{B}-3")].place, shared(&cell(1, 0)));
    assert_eq!(merged.cards[&format!("{B}-4")].place, shared(&cell(2, 0)));
    merged.validate().unwrap();
}

#[test]
fn a_folder_left_empty_by_a_merge_is_removed() {
    let base_local = folder("Tools", &[1]);
    let base = project(&base_local, A);
    let local = project(&edit(&base_local, Edit::Remove { id: 1 }, None), A);
    assert!(local.groups.is_empty());
    let remote = base.into_local(&Layout::default(), B, None).unwrap();
    let remote = project(&edit(&remote, Edit::Rename { id: 1, title: "Renamed".into() }, None), B);

    // Removing the folder and renaming it are both edits to it.
    let plan = merge(&base, &local, &remote, &BTreeMap::new());
    assert!(matches!(plan.conflicts.as_slice(), [Conflict { field: Field::Group, .. }]));
    let choices = BTreeMap::from([(plan.conflicts[0].key.clone(), Choice::Remote)]);
    let merged = merge(&base, &local, &remote, &choices).layout.unwrap();
    // Its only member was removed, so the folder goes with it.
    assert!(merged.groups.is_empty());
    assert!(merged.cards.is_empty());
}

#[test]
fn folding_and_moving_the_same_group_ask_about_its_whole_shape() {
    let base_local = area("Tools", Rect { x: 0, y: 0, w: 3, h: 3 });
    let base_local = add(&base_local, file("a.txt"), "A", inside(1, 0, 0));
    let base = project(&base_local, A);
    let compact = Rect { x: 0, y: 0, w: 1, h: 1 };
    let moved = Rect { x: 4, y: 0, w: 3, h: 3 };
    let local = project(&edit(&base_local, Edit::SetGroupMode { id: 1, mode: DisplayMode::Compact, rect: compact }, None), A);
    let remote = project(&edit(&base_local, Edit::SetGroupRect { id: 1, rect: moved }, None), A);

    let plan = merge(&base, &local, &remote, &BTreeMap::new());
    assert!(matches!(plan.conflicts.as_slice(), [Conflict { field: Field::GroupRect, .. }]));
    let shape = |mode: &str, rect: &Rect| serde_json::json!({
        "display_mode": mode,
        "rect": { "x": rect.x, "y": rect.y, "w": rect.w, "h": rect.h },
    });
    assert_eq!(plan.conflicts[0].local, shape("compact", &compact));
    assert_eq!(plan.conflicts[0].remote, shape("expanded", &moved));
    let choices = BTreeMap::from([(plan.conflicts[0].key.clone(), Choice::Local)]);
    let merged = merge(&base, &local, &remote, &choices).layout.unwrap();
    assert_eq!(merged, local);
}

#[test]
fn workspaces_merge_order_titles_and_per_workspace_geometry_independently() {
    let base_layout = add(&Layout::default(), file("a.txt"), "A", grid(0));
    let base = project(&base_layout, A);

    // Local adds workspace "Work" and a card in it.
    let (local_layout, work_id) = base_layout
        .edit(
            base_layout.revision,
            Edit::CreateWorkspace {
                title: "Work".into(),
            },
            None,
        )
        .unwrap();
    let work_id = work_id.unwrap();
    let local_layout = add(
        &local_layout,
        file("work.txt"),
        "WorkCard",
        Place::Grid {
            workspace: work_id,
            group: None,
            x: 0,
            y: 0,
        },
    );
    let local = project(&local_layout, A);

    // Remote adds workspace "Play" and a card in it.
    let (remote_layout, play_id) = base_layout
        .edit(
            base_layout.revision,
            Edit::CreateWorkspace {
                title: "Play".into(),
            },
            None,
        )
        .unwrap();
    let play_id = play_id.unwrap();
    let remote_layout = add(
        &remote_layout,
        file("play.txt"),
        "PlayCard",
        Place::Grid {
            workspace: play_id,
            group: None,
            x: 0,
            y: 0,
        },
    );
    let remote = project(&remote_layout, B);

    let merged = merge(&base, &local, &remote, &BTreeMap::new()).layout.unwrap();
    assert_eq!(merged.workspaces.order.len(), 3);
    assert_eq!(merged.workspaces.items.len(), 3);
    merged.validate().unwrap();

    // Roundtrip to local layout preserves all 3 workspaces and cards.
    let applied = merged.into_local(&local_layout, A, None).unwrap();
    assert_eq!(applied.workspaces.len(), 3);
    assert_eq!(applied.cards.len(), 3);

    // Legacy v1/0.30.8 snapshot with empty workspaces still validates and applies.
    let mut legacy = base.clone();
    legacy.workspaces = SharedWorkspaces::default();
    legacy.validate().unwrap();
    let legacy_applied = legacy.into_local(&Layout::default(), A, None).unwrap();
    assert_eq!(legacy_applied.workspaces.len(), 1);
    assert_eq!(legacy_applied.cards.len(), 1);
}

/// The layout both devices start from: two cards in the first workspace and
/// one in a second workspace called "Work". Returns it with `Work`'s identity.
fn with_work() -> (Layout, u32) {
    let layout = add(&Layout::default(), file("a.txt"), "A", grid(0));
    let layout = add(&layout, file("b.txt"), "B", grid(1));
    let layout = edit(
        &layout,
        Edit::CreateWorkspace {
            title: "Work".into(),
        },
        None,
    );
    let work = layout.workspaces[1].id;
    let layout = add(
        &layout,
        file("work.txt"),
        "WorkCard",
        Place::Grid {
            workspace: work,
            group: None,
            x: 0,
            y: 0,
        },
    );
    (layout, work)
}

#[test]
fn a_card_kept_by_choice_takes_back_the_workspace_another_device_deleted() {
    let (base_layout, work) = with_work();
    let base = project(&base_layout, A);
    // This device deletes the workspace and everything in it.
    let deleted = edit(
        &base_layout,
        Edit::RemoveWorkspace {
            id: work,
            target: None,
        },
        None,
    );
    let local = project(&deleted, A);
    // The other device renames the card that lives there.
    let remote = base.into_local(&Layout::default(), B, None).unwrap();
    let remote = edit(
        &remote,
        Edit::Rename {
            id: 3,
            title: "Renamed".into(),
        },
        None,
    );
    let remote = project(&remote, B);
    let (workspace, card) = (format!("{A}-2"), format!("{A}-3"));

    // The card was removed here and changed there: that is for the user to say.
    let plan = merge(&base, &local, &remote, &BTreeMap::new());
    assert_eq!(
        plan.conflicts.iter().map(|conflict| conflict.key.clone()).collect::<Vec<_>>(),
        [format!("card:{card}")]
    );

    // Keeping what this device did leaves the workspace gone.
    let choices = BTreeMap::from([(plan.conflicts[0].key.clone(), Choice::Local)]);
    let merged = merge(&base, &local, &remote, &choices).layout.unwrap();
    assert_eq!(merged.workspaces.order, [format!("{A}-1")]);
    assert_eq!(merged.cards.len(), 2);

    // Keeping the other device's card takes the workspace it lives in along,
    // listed where that device has it.
    let choices = BTreeMap::from([(plan.conflicts[0].key.clone(), Choice::Remote)]);
    let merged = merge(&base, &local, &remote, &choices).layout.unwrap();
    assert_eq!(merged.workspaces.order, [format!("{A}-1"), workspace.clone()]);
    assert_eq!(merged.workspaces.items[&workspace].title, "Work");
    assert_eq!(
        merged.workspaces.items[&workspace].cards[&card].title,
        "Renamed"
    );
    merged.validate().unwrap();
    let applied = merged.into_local(&deleted, A, None).unwrap();
    assert_eq!(applied.workspaces.len(), 2);
    assert_eq!(
        applied.cards.iter().map(|card| card.title.as_str()).collect::<Vec<_>>(),
        ["A", "B", "Renamed"]
    );
}

#[test]
fn a_card_added_to_a_workspace_another_device_deleted_stays_with_it() {
    let (base_layout, work) = with_work();
    let base = project(&base_layout, A);
    let local = project(
        &edit(
            &base_layout,
            Edit::RemoveWorkspace {
                id: work,
                target: None,
            },
            None,
        ),
        A,
    );
    // The other device, not knowing, files a new shortcut there.
    let remote = base.into_local(&Layout::default(), B, None).unwrap();
    let work = remote.workspaces[1].id;
    let remote = add(
        &remote,
        file("new.txt"),
        "New",
        Place::Grid {
            workspace: work,
            group: None,
            x: 1,
            y: 0,
        },
    );
    let remote = project(&remote, B);

    let plan = merge(&base, &local, &remote, &BTreeMap::new());
    assert!(plan.conflicts.is_empty(), "{:?}", plan.conflicts);
    let merged = plan.layout.unwrap();
    // The card that was there went with this device's deletion. The new one
    // stays, and so does the workspace it was filed in.
    let workspace = format!("{A}-2");
    assert_eq!(merged.workspaces.order, [format!("{A}-1"), workspace.clone()]);
    let cards = &merged.workspaces.items[&workspace].cards;
    assert_eq!(cards.len(), 1);
    assert!(cards.values().all(|card| card.title == "New"));
    merged.validate().unwrap();
}

#[test]
fn an_old_format_snapshot_reads_and_a_new_write_is_v3() {
    // What a build before whole-cell groups wrote: a 4x3 group whose members
    // sit in the rows below its heading (y=1 and y=2 if migrated from v1/v2).
    let rect = Rect { x: 0, y: 0, w: 4, h: 3 };
    let local = area("Tools", rect);
    let local = add(&local, file("a.txt"), "A", inside(1, 0, 1));
    let local = add(&local, file("b.txt"), "B", inside(1, 1, 1));
    let wire = project(&local, A);
    // Save it the way the older build did: no display mode.
    let mut saved = serde_json::to_value(&wire).unwrap();
    for group in saved["groups"].as_object_mut().unwrap().values_mut() {
        group.as_object_mut().unwrap().remove("display_mode");
    }
    let saved: PortableLayout = serde_json::from_value(saved).unwrap();
    saved.validate().unwrap();
    assert_eq!(saved.groups[&format!("{A}-1")].rect, rect);
    // It reads back with the whole rect, members where they were, and row 2 free.
    let remote = saved.into_local(&Layout::default(), B, None).unwrap();
    assert_eq!(remote.groups[0].rect, rect);
    assert_eq!(remote.groups[0].display_mode, DisplayMode::Expanded);
    assert_eq!(remote.cards[0].place, inside(1, 0, 1));
    assert_eq!(remote.cards[1].place, inside(1, 1, 1));
    let with_bottom = remote.edit(remote.revision, Edit::Add {
        selection: 0,
        title: "C".into(),
        place: inside(1, 0, 2),
        duplicate: true,
    }, Some(file("c.txt"))).unwrap().0;
    assert_eq!(with_bottom.cards[2].place, inside(1, 0, 2));
    with_bottom.validate().unwrap();

    // What this build writes is v3, and it round-trips.
    let wire = project(&local, A);
    let json = serde_json::to_string(&wire).unwrap();
    assert!(json.contains(r#""display_mode":"expanded""#));
    let written = saved_from_json(&json);
    assert_eq!(written.groups[&format!("{A}-1")].rect, rect);
    let back = written.into_local(&Layout::default(), B, None).unwrap();
    assert_eq!(back.cards[0].place, inside(1, 0, 1));
    assert_eq!(back.cards[1].place, inside(1, 1, 1));
    back.validate().unwrap();
}

#[test]
fn empty_group_names_round_trip_and_merge_across_primary_and_secondary_workspaces() {
    // Primary workspace: named -> empty, empty -> named, path/URL sanitization still applies.
    let base = Layout::default();
    let (base, g1) = base.edit(0, Edit::CreateGroup {
        workspace: 1, title: "Work".into(), rect: Some(Rect { x: 0, y: 0, w: 2, h: 2 }),
    }, None).unwrap();
    let g1 = g1.unwrap();
    let (base, _) = base.edit(base.revision, Edit::CreateWorkspace { title: "Second".into() }, None).unwrap();
    let ws2 = base.workspaces[1].id;
    let (base, g2) = base.edit(base.revision, Edit::CreateGroup {
        workspace: ws2, title: "".into(), rect: Some(Rect { x: 0, y: 0, w: 2, h: 2 }),
    }, None).unwrap();
    let g2 = g2.unwrap();
    let base_wire = project(&base, A);
    assert_eq!(base_wire.groups[&format!("{A}-{g1}")].title, "Work");
    assert_eq!(base_wire.workspaces.items[&format!("{A}-{ws2}")].groups[&format!("{A}-{g2}")].title, "");

    // Round-trip into another device preserves both empty and non-empty names.
    let on_b = base_wire.into_local(&Layout::default(), B, None).unwrap();
    let b_g1 = on_b.groups.iter().find(|g| g.workspace == on_b.default_workspace_id()).unwrap().id;
    let b_ws2 = on_b.workspaces[1].id;
    let b_g2 = on_b.groups.iter().find(|g| g.workspace == b_ws2).unwrap().id;
    assert_eq!(on_b.groups.iter().find(|g| g.id == b_g2).unwrap().title, "");

    // Local clears primary group to "", remote renames secondary empty group to "Media".
    let local = on_b.edit(on_b.revision, Edit::Rename { id: b_g1, title: "".into() }, None).unwrap().0;
    let remote = on_b.edit(on_b.revision, Edit::Rename { id: b_g2, title: "Media".into() }, None).unwrap().0;
    let merged = merge(&base_wire, &project(&local, B), &project(&remote, B), &BTreeMap::new())
        .layout
        .unwrap();
    assert_eq!(merged.groups[&format!("{A}-{g1}")].title, "");
    assert_eq!(merged.workspaces.items[&format!("{A}-{ws2}")].groups[&format!("{A}-{g2}")].title, "Media");
    let applied = merged.into_local(&on_b, B, None).unwrap();
    assert_eq!(applied.groups.iter().find(|g| g.id == b_g1).unwrap().title, "");
    assert_eq!(applied.groups.iter().find(|g| g.id == b_g2).unwrap().title, "Media");

    // Conflicting rename on an empty group (one clears to "", one names it) surfaces a Title conflict.
    let clear_base = applied.clone();
    let clear_base_wire = project(&clear_base, B);
    let l_renamed = clear_base.edit(clear_base.revision, Edit::Rename { id: b_g2, title: "Local".into() }, None).unwrap().0;
    let r_cleared = clear_base.edit(clear_base.revision, Edit::Rename { id: b_g2, title: "".into() }, None).unwrap().0;
    let conflict = merge(&clear_base_wire, &project(&l_renamed, B), &project(&r_cleared, B), &BTreeMap::new());
    assert!(conflict.conflicts.iter().any(|c| matches!(c.field, Field::Title)));
}

#[test]
fn expanded_memory_stays_local_and_drops_stale_members_after_sync() {
    let base = area("Tools", Rect { x: 0, y: 0, w: 3, h: 3 });
    let base = add(&base, file("a.txt"), "A", inside(1, 0, 0));
    let base = add(&base, file("b.txt"), "B", inside(1, 2, 1));
    let folded = base.edit(base.revision, Edit::FoldGroup { id: 1 }, None).unwrap().0;
    assert!(folded.groups[0].last_expanded.is_some());

    // Projected portable layout never carries local memory.
    let wire = project(&folded, A);
    let json = serde_json::to_string(&wire).unwrap();
    assert!(!json.contains("last_expanded"));

    // Arriving on another device brings no memory.
    let on_b = wire.into_local(&Layout::default(), B, None).unwrap();
    assert_eq!(on_b.groups[0].last_expanded, None);

    // Remote removes card A (id 2) while local still has memory for both A (2) and B (3).
    let remote = base.edit(base.revision, Edit::Remove { id: 2 }, None).unwrap().0;
    let merged = merge(&project(&base, A), &wire, &project(&remote, A), &BTreeMap::new())
        .layout
        .unwrap();
    let synced = merged.into_local(&folded, A, None).unwrap();
    let removed_id = folded.cards.iter().find(|c| c.title == "A").unwrap().id;
    let kept_id = folded.cards.iter().find(|c| c.title == "B").unwrap().id;
    let mem = synced.groups[0].last_expanded.as_ref().expect("card B still matches");
    assert!(mem.cells.contains_key(&kept_id));
    assert!(!mem.cells.contains_key(&removed_id), "removed member must be dropped from memory");

    // Remote expands a folded group while local kept it folded with memory: local memory is cleared.
    let folded_wire = project(&folded, A);
    let remote_expanded = folded.edit(folded.revision, Edit::ExpandGroup { id: 1, rect: None }, None).unwrap().0;
    let merged_open = merge(&folded_wire, &folded_wire, &project(&remote_expanded, A), &BTreeMap::new())
        .layout
        .unwrap();
    let synced_open = merged_open.into_local(&folded, A, None).unwrap();
    assert_eq!(synced_open.groups[0].display_mode, DisplayMode::Expanded);
    assert_eq!(synced_open.groups[0].last_expanded, None);
}

fn saved_from_json(json: &str) -> PortableLayout {
    serde_json::from_str(json).unwrap()
}
