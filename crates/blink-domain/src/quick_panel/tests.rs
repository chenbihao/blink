use super::*;

fn grid(x: u32, y: u32, group: Option<u32>) -> Place {
    Place::Grid { group, x, y }
}

fn target() -> Target {
    Target::File {
        path: std::env::temp_dir()
            .join("中文.txt")
            .to_str()
            .unwrap()
            .into(),
    }
}

fn web_drop(host: &str) -> DropItem {
    let url = format!("https://{host}.example");
    DropItem {
        source: url.clone(),
        resolution: Some((Target::from_url(&url).unwrap(), host.into())),
    }
}

#[test]
fn drop_preview_reports_each_item_and_leaves_layout_unchanged_until_commit() {
    let layout = add(&Layout::default(), grid(0, 0, None));
    let viewport = Rect {
        x: 0,
        y: 0,
        w: 3,
        h: 1,
    };
    let anchor = grid(0, 0, None);
    let rows = layout
        .plan_drop(
            viewport,
            anchor,
            vec![
                DropItem {
                    source: "missing".into(),
                    resolution: None,
                },
                DropItem {
                    source: "already pinned".into(),
                    resolution: Some((target(), "duplicate".into())),
                },
                web_drop("first"),
                web_drop("second"),
                web_drop("full"),
            ],
        )
        .unwrap();
    assert_eq!(
        rows.iter().map(|row| row.status).collect::<Vec<_>>(),
        [
            DropStatus::InvalidTarget,
            DropStatus::Duplicate,
            DropStatus::Ready,
            DropStatus::Ready,
            DropStatus::NoSpace,
        ]
    );
    assert_eq!(rows[2].place, Some(grid(1, 0, None)));
    assert_eq!(rows[3].place, Some(grid(2, 0, None)));
    assert_eq!(layout.cards.len(), 1);
    let selected = vec![rows[3].placement.clone().unwrap()];
    assert_eq!(
        layout.commit_drop(0, selected.clone(), anchor, false)
            .unwrap_err(),
        LayoutError::Conflict
    );
    let (next, id) = layout.commit_drop(1, selected, anchor, false).unwrap();
    assert_eq!((next.revision, next.cards.len()), (2, 2));
    assert_eq!(
        next.cards.iter().find(|card| card.id == id).unwrap().place,
        grid(2, 0, None)
    );
}

#[test]
fn confirmed_dock_items_compact_at_the_original_insertion_point_in_order() {
    let layout = add(
        &add(&Layout::default(), Place::Dock { index: 0 }),
        Place::Dock { index: 1 },
    );
    let anchor = Place::Dock { index: 1 };
    let rows = layout
        .plan_drop(
            Rect {
                x: 0,
                y: 0,
                w: 1,
                h: 1,
            },
            anchor,
            vec![web_drop("unchecked"), web_drop("a"), web_drop("b")],
        )
        .unwrap();
    let selected = rows
        .into_iter()
        .skip(1)
        .filter_map(|row| row.placement)
        .collect();
    let (next, focus) = layout.commit_drop(2, selected, anchor, false).unwrap();
    assert_eq!(next.revision, 3);
    assert_eq!(next.cards[2].id, focus);
    assert_eq!(next.cards[2].place, Place::Dock { index: 1 });
    assert_eq!(next.cards[3].place, Place::Dock { index: 2 });
    assert_eq!(next.cards[1].place, Place::Dock { index: 3 });
}

fn add(layout: &Layout, place: Place) -> Layout {
    layout
        .edit(
            layout.revision,
            Edit::Add {
                selection: 1,
                title: "中文".into(),
                place,
                duplicate: true,
            },
            Some(target()),
        )
        .unwrap()
        .0
}

#[test]
fn placing_in_newly_visible_cells_extends_only_the_occupied_canvas() {
    let layout = add(&Layout::default(), grid(0, 0, None));
    let expanded = add(&layout, grid(13, 7, None));
    assert_eq!((layout.columns, layout.rows), (12, 6));
    assert_eq!((expanded.columns, expanded.rows), (14, 8));
    assert_eq!(expanded.cards[0], layout.cards[0]);

    let group = Rect {
        x: 14,
        y: 6,
        w: 2,
        h: 3,
    };
    let (expanded, _) = expanded
        .edit(
            expanded.revision,
            Edit::CreateGroup {
                title: "工作".into(),
                rect: group,
            },
            None,
        )
        .unwrap();
    assert_eq!((expanded.columns, expanded.rows), (16, 9));

    let reopened: Layout =
        serde_json::from_value(serde_json::to_value(&expanded).unwrap()).unwrap();
    reopened.validate().unwrap();
    assert_eq!(reopened.cards[1].place, grid(13, 7, None));
    assert_eq!(reopened.groups[0].rect, group);
    assert_eq!(
        reopened
            .edit(
                reopened.revision,
                Edit::Move {
                    id: 1,
                    place: grid(MAX_COLUMNS, 0, None)
                },
                None
            )
            .unwrap_err(),
        LayoutError::NoSpace
    );
}

#[test]
fn same_span_swap_and_dock_reorder_keep_identities() {
    let layout = add(&add(&Layout::default(), grid(0, 0, None)), grid(1, 0, None));
    let layout = layout
        .edit(
            2,
            Edit::Move {
                id: 1,
                place: grid(1, 0, None),
            },
            None,
        )
        .unwrap()
        .0;
    assert_eq!(layout.cards[0].place, grid(1, 0, None));
    assert_eq!(layout.cards[1].place, grid(0, 0, None));
    let layout = layout
        .edit(
            3,
            Edit::Move {
                id: 1,
                place: Place::Dock { index: 0 },
            },
            None,
        )
        .unwrap()
        .0;
    let layout = layout
        .edit(
            4,
            Edit::Move {
                id: 2,
                place: Place::Dock { index: 1 },
            },
            None,
        )
        .unwrap()
        .0;
    let layout = layout
        .edit(
            5,
            Edit::Move {
                id: 1,
                place: Place::Dock { index: 2 },
            },
            None,
        )
        .unwrap()
        .0;
    assert_eq!(layout.cards[0].place, Place::Dock { index: 1 });
    assert_eq!(layout.cards[1].place, Place::Dock { index: 0 });
}

#[test]
fn undo_walks_back_through_a_refilled_cell_without_placing_conflicts() {
    let first = add(&Layout::default(), grid(0, 0, None));
    let emptied = first.edit(1, Edit::Remove { id: 1 }, None).unwrap().0;
    assert_eq!(
        emptied.edit(0, Edit::Remove { id: 1 }, None).unwrap_err(),
        LayoutError::Conflict
    );
    let refilled = add(&emptied, grid(0, 0, None));
    let (restored, focus) = refilled.restored(&emptied).unwrap();
    assert_eq!(
        (restored.cards.len(), restored.revision, focus),
        (0, refilled.revision + 1, None)
    );
    let (restored, focus) = restored.restored(&first).unwrap();
    assert_eq!((focus, restored.next_id), (Some(1), refilled.next_id));
    assert_eq!(restored.cards[0].place, grid(0, 0, None));
    assert_eq!(restored.launch_target(1).unwrap(), &target());
}

#[test]
fn duplicates_are_planned_after_ready_rows_and_join_only_on_request() {
    let layout = add(&Layout::default(), grid(0, 0, None));
    let viewport = Rect {
        x: 0,
        y: 0,
        w: 4,
        h: 1,
    };
    let anchor = grid(0, 0, None);
    let rows = layout
        .plan_drop(
            viewport,
            anchor,
            vec![
                DropItem {
                    source: "already pinned".into(),
                    resolution: Some((target(), "duplicate".into())),
                },
                web_drop("a"),
                web_drop("b"),
                web_drop("a"),
            ],
        )
        .unwrap();
    assert_eq!(
        rows.iter().map(|row| row.status).collect::<Vec<_>>(),
        [DropStatus::Duplicate, DropStatus::Ready, DropStatus::Ready, DropStatus::Duplicate]
    );
    assert_eq!(rows[0].existing, Some(1));
    assert_eq!(rows[0].place, Some(grid(3, 0, None)));
    assert_eq!(rows[1].place, Some(grid(1, 0, None)));
    assert_eq!(rows[2].place, Some(grid(2, 0, None)));
    assert_eq!(rows[3].place, None);

    let ready = rows[1..3].iter().filter_map(|row| row.placement.clone()).collect();
    let next = layout.commit_drop(1, ready, anchor, false).unwrap().0;
    assert_eq!(next.cards.len(), 3);
    let again = next
        .commit_drop(
            2,
            vec![rows[0].placement.clone().unwrap()],
            anchor,
            true,
        )
        .unwrap()
        .0;
    assert_eq!(again.cards.len(), 4);
    assert!(again.validate().is_ok());
}

#[test]
fn dissolve_commits_all_members_and_group_removal_together() {
    let (layout, group) = Layout::default()
        .edit(
            0,
            Edit::CreateGroup {
                title: "工作".into(),
                rect: Rect {
                    x: 1,
                    y: 1,
                    w: 2,
                    h: 2,
                },
            },
            None,
        )
        .unwrap();
    let layout = add(&layout, grid(1, 0, group));
    assert!(
        layout
            .edit(
                2,
                Edit::SetGroupRect {
                    id: 1,
                    rect: Rect {
                        x: 1,
                        y: 1,
                        w: 1,
                        h: 2
                    },
                },
                None
            )
            .is_err()
    );
    assert!(
        layout
            .edit(
                2,
                Edit::Dissolve {
                    id: 1,
                    placements: HashMap::new()
                },
                None
            )
            .is_err()
    );
    let next = layout
        .edit(
            2,
            Edit::Dissolve {
                id: 1,
                placements: [(2, grid(2, 2, None))].into(),
            },
            None,
        )
        .unwrap()
        .0;
    assert!(next.groups.is_empty());
    assert_eq!(next.cards[0].place, grid(2, 2, None));
}

#[test]
fn layout_lock_leaves_rebinding_available() {
    let layout = add(&Layout::default(), grid(0, 0, None));
    let layout = layout.edit(1, Edit::Lock { locked: true }, None).unwrap().0;
    assert_eq!(
        layout.edit(2, Edit::Remove { id: 1 }, None).unwrap_err(),
        LayoutError::Locked
    );
    assert!(
        layout
            .edit(
                2,
                Edit::Rebind {
                    id: 1,
                    selection: 1
                },
                Some(target())
            )
            .is_ok()
    );
}
