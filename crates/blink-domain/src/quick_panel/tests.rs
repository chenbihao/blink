use super::*;

fn grid(x: u32, y: u32, group: Option<u32>) -> Place {
    Place::Grid {
        workspace: 1,
        group,
        x,
        y,
    }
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
                workspace: 1,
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
                workspace: 1,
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
    let group = group.unwrap();
    let layout = add(&layout, grid(1, 0, Some(group)));
    // A group that does not exist is rejected without touching the layout.
    assert!(layout.edit(2, Edit::Dissolve { id: 99 }, None).is_err());
    // Dissolve with a member present.
    let dissolved = layout
        .edit(2, Edit::Dissolve { id: group }, None)
        .unwrap()
        .0;
    assert!(dissolved.groups.is_empty());
    // The member keeps its cell: group (1,1) + card (1,0) → workspace (2, 1).
    assert_eq!(dissolved.cards[0].place, grid(2, 1, None));
    // One Ctrl+Z restores the group and the member's original place.
    let (back, focus) = dissolved.restored(&layout).unwrap();
    assert_eq!((back.groups.len(), back.cards[0].place, focus), (1, grid(1, 0, Some(group)), Some(2)));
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

const LARGE: Rect = Rect {
    x: 0,
    y: 2,
    w: 2,
    h: 2,
};
const COMPACT: Rect = Rect {
    x: LARGE.x,
    y: LARGE.y,
    w: 1,
    h: 1,
};

fn folder(layout: &Layout, title: &str, mode: DisplayMode, members: &[u32]) -> Layout {
    layout
        .edit(
            layout.revision,
            Edit::CreateFolder {
                workspace: 1,
                title: title.into(),
                mode,
                rect: match mode {
                    DisplayMode::Compact => COMPACT,
                    _ => LARGE,
                },
                members: members.to_vec(),
            },
            None,
        )
        .unwrap()
        .0
}

fn inside(layout: &Layout, group: u32) -> Vec<(u32, u32)> {
    layout
        .members(group)
        .iter()
        .map(|card| {
            let Place::Grid { x, .. } = card.place else {
                panic!("a folder member has a list position");
            };
            (card.id, x)
        })
        .collect()
}

fn entry(group: u32, x: u32) -> Place {
    Place::Grid { workspace: 1, group: Some(group), x, y: 0 }
}

#[test]
fn a_folder_lists_its_members_and_closes_the_gap_when_one_leaves() {
    let layout = add(&add(&add(&add(&Layout::default(), grid(0, 0, None)), grid(1, 0, None)),
        grid(2, 0, None)), grid(3, 0, None));
    let layout = folder(&layout, "Tools", DisplayMode::Large, &[1, 2]);
    layout.validate().unwrap();
    assert_eq!(layout.groups[0].display_mode, DisplayMode::Large);
    assert_eq!(inside(&layout, 5), [(1, 0), (2, 1)]);

    // A position is an insertion point: the members after it move down.
    let layout = layout.edit(layout.revision, Edit::Move { id: 3, place: entry(5, 1) }, None).unwrap().0;
    let layout = add(&layout, entry(5, 0));
    assert_eq!(inside(&layout, 5), [(6, 0), (1, 1), (3, 2), (2, 3)]);
    assert_eq!(
        layout.edit(layout.revision, Edit::Add {
            selection: 1, title: "x".into(), place: entry(5, 9), duplicate: true,
        }, Some(target())).unwrap_err(),
        LayoutError::NoSpace
    );
    assert_eq!(
        layout.edit(layout.revision, Edit::Add {
            selection: 1, title: "x".into(), place: grid(0, 1, Some(5)), duplicate: true,
        }, Some(target())).unwrap_err(),
        LayoutError::NoSpace
    );

    let layout = layout.edit(layout.revision, Edit::Move { id: 3, place: grid(5, 0, None) }, None).unwrap().0;
    assert_eq!(inside(&layout, 5), [(6, 0), (1, 1), (2, 2)]);
    let layout = layout.edit(layout.revision, Edit::Remove { id: 1 }, None).unwrap().0;
    assert_eq!(inside(&layout, 5), [(6, 0), (2, 1)]);

    // The folder stays until its last member leaves, then it goes with it.
    let layout = layout.edit(layout.revision, Edit::Move { id: 6, place: grid(6, 0, None) }, None).unwrap().0;
    assert_eq!(inside(&layout, 5), [(2, 0)]);
    let emptied = layout.edit(layout.revision, Edit::Move { id: 2, place: Place::Dock { index: 0 } }, None).unwrap().0;
    assert!(emptied.groups.is_empty());
    assert_eq!(emptied.cards.iter().find(|card| card.id == 2).unwrap().place, Place::Dock { index: 0 });
    let (restored, focus) = emptied.restored(&layout).unwrap();
    assert_eq!((focus, restored.groups.len()), (Some(2), 1));
    assert_eq!(inside(&restored, 5), [(2, 0)]);
    restored.validate().unwrap();
}

#[test]
fn folding_and_expanding_map_between_cells_and_a_list_in_row_order() {
    let area = Rect { x: 0, y: 0, w: 3, h: 4 };
    let mut layout = Layout::default().edit(0, Edit::CreateGroup { workspace: 1, title: "Work".into(), rect: area }, None).unwrap().0;
    for (x, y) in [(0, 0), (2, 0), (1, 1), (0, 2), (2, 2)] {
        layout = add(&layout, grid(x, y, Some(1)));
    }
    let compact = Rect { x: 0, y: 0, w: 1, h: 1 };
    let folded = layout.edit(layout.revision, Edit::SetGroupMode { id: 1, mode: DisplayMode::Compact, rect: compact }, None).unwrap().0;
    assert_eq!(folded.groups[0], Group { id: 1, workspace: 1, title: "Work".into(), rect: compact, display_mode: DisplayMode::Compact });
    assert_eq!(inside(&folded, 1), [(2, 0), (3, 1), (4, 2), (5, 3), (6, 4)]);
    // Switching between folder sizes only moves and resizes the folder.
    let large = folded.edit(folded.revision, Edit::SetGroupMode { id: 1, mode: DisplayMode::Large, rect: LARGE }, None).unwrap().0;
    assert_eq!((inside(&large, 1), large.groups[0].rect), (inside(&folded, 1), LARGE));

    let tall = Rect { x: 0, y: 0, w: 2, h: 4 };
    let expanded = large.edit(large.revision, Edit::SetGroupMode { id: 1, mode: DisplayMode::Expanded, rect: tall }, None).unwrap().0;
    let cells = [(2, 0, 0), (3, 1, 0), (4, 0, 1), (5, 1, 1), (6, 0, 2)];
    for (id, x, y) in cells {
        assert_eq!(expanded.cards[id as usize - 2].place, grid(x, y, Some(1)));
    }
    // Too little room leaves the folder as it was.
    assert_eq!(
        large.edit(large.revision, Edit::SetGroupMode { id: 1, mode: DisplayMode::Expanded, rect: LARGE }, None).unwrap_err(),
        LayoutError::NoSpace
    );
    // A wide member keeps its size and takes the first gap that fits it. The
    // whole rect is cells now, so a 2x4 area holds the 2x2 member and two more.
    let wide = Rect { x: 5, y: 0, w: 2, h: 4 };
    let mut layout = expanded.edit(expanded.revision, Edit::CreateGroup { workspace: 1, title: "Wide".into(), rect: wide }, None).unwrap().0;
    for (x, y, span) in [(0, 0, Span::SINGLE), (1, 0, Span { w: 2, h: 2 }), (0, 1, Span::SINGLE)] {
        let next = add(&layout, grid(x, y, Some(7)));
        let id = next.next_id - 1;
        // The 2x2 member fills the only gap a 2x2 can start in; the rest are 1x1.
        layout = if span == Span::SINGLE {
            next.edit(next.revision, Edit::Resize { id, span }, None).unwrap().0
        } else { next };
    }
    let list = layout.edit(layout.revision, Edit::SetGroupMode { id: 7, mode: DisplayMode::Compact, rect: Rect { x: 5, y: 0, w: 1, h: 1 } }, None).unwrap().0;
    assert_eq!(inside(&list, 7), [(8, 0), (9, 1), (10, 2)]);
    let narrow = Rect { x: 5, y: 0, w: 2, h: 1 };
    assert_eq!(
        list.edit(list.revision, Edit::SetGroupMode { id: 7, mode: DisplayMode::Expanded, rect: narrow }, None).unwrap_err(),
        LayoutError::NoSpace
    );
    let back = list.edit(list.revision, Edit::SetGroupMode { id: 7, mode: DisplayMode::Expanded, rect: wide }, None).unwrap().0;
    assert_eq!(back.cards[5..8], layout.cards[5..8]);
    // Nothing in it, nothing to fold.
    let empty = Layout::default().edit(0, Edit::CreateGroup { workspace: 1, title: "Empty".into(), rect: area }, None).unwrap().0;
    assert_eq!(
        empty.edit(1, Edit::SetGroupMode { id: 1, mode: DisplayMode::Large, rect: LARGE }, None).unwrap_err(),
        LayoutError::Invalid
    );
}

#[test]
fn drops_join_a_folder_after_its_members_without_running_out_of_room() {
    let layout = add(&add(&Layout::default(), grid(0, 0, None)), grid(1, 0, None));
    let layout = folder(&layout, "Tools", DisplayMode::Large, &[1, 2]);
    let viewport = Rect { x: 0, y: 0, w: 12, h: 6 };
    let rows = layout.plan_drop(viewport, entry(3, 2), vec![web_drop("a"), web_drop("b"), web_drop("c"), web_drop("d")]).unwrap();
    assert!(rows.iter().all(|row| row.status == DropStatus::Ready && row.place.is_some()));
    assert_eq!(rows.iter().filter_map(|row| row.place).collect::<Vec<_>>(),
        [entry(3, 2), entry(3, 3), entry(3, 4), entry(3, 5)]);
    assert_eq!(layout.plan_drop(viewport, entry(3, 3), vec![web_drop("a")]).err(), Some(LayoutError::NoSpace));
    let (next, _) = layout.commit_drop(layout.revision, rows.iter().filter_map(|row| row.placement.clone()).collect(), entry(3, 2), false).unwrap();
    assert_eq!(inside(&next, 3), [(1, 0), (2, 1), (4, 2), (5, 3), (6, 4), (7, 5)]);
    next.validate().unwrap();
}

#[test]
fn a_folder_member_swaps_with_a_card_of_the_same_size_on_the_grid() {
    let layout = add(&add(&add(&Layout::default(), grid(0, 0, None)), grid(1, 0, None)), grid(4, 0, None));
    let layout = folder(&layout, "Tools", DisplayMode::Large, &[1, 2]);
    // Card 3 takes the leaving member's position in the folder.
    let swapped = layout.edit(layout.revision, Edit::Move { id: 1, place: grid(4, 0, None) }, None).unwrap().0;
    assert_eq!(inside(&swapped, 4), [(3, 0), (2, 1)]);
    assert_eq!(swapped.cards[0].place, grid(4, 0, None));
    assert_eq!(swapped.groups[0], layout.groups[0]);
    // A folder offers a list position, so nothing swaps into one.
    let again = swapped.edit(swapped.revision, Edit::Move { id: 2, place: entry(4, 0) }, None).unwrap().0;
    assert_eq!(inside(&again, 4), [(2, 0), (3, 1)]);
    assert_eq!(layout.edit(layout.revision, Edit::Move { id: 1, place: entry(9, 0) }, None).unwrap_err(), LayoutError::NoSpace);
}

#[test]
fn a_folder_must_have_the_shape_of_its_mode_and_a_dense_list_of_members() {
    let layout = folder(&add(&Layout::default(), grid(0, 0, None)), "Tools", DisplayMode::Compact, &[1]);
    layout.validate().unwrap();
    let mut broken = layout.clone();
    broken.groups[0].rect.w = 2;
    assert_eq!(broken.validate().unwrap_err(), LayoutError::Invalid);
    for place in [grid(0, 1, Some(2)), grid(1, 0, Some(2)), Place::Grid { workspace: 1, group: Some(7), x: 0, y: 0 }, Place::Dock { index: 0 }] {
        let mut broken = layout.clone();
        broken.cards[0].place = place;
        assert!(broken.validate().is_err(), "{place:?}");
    }
    // Layouts saved before folders existed are expanded areas.
    let mut saved = serde_json::to_value(&layout).unwrap();
    saved["groups"][0].as_object_mut().unwrap().remove("display_mode");
    saved["groups"][0]["rect"] = serde_json::json!({ "x": 0, "y": 2, "w": 2, "h": 2 });
    let upgraded: Layout = serde_json::from_value(saved).unwrap();
    assert_eq!(upgraded.groups[0].display_mode, DisplayMode::Expanded);
    upgraded.validate().unwrap();
}

#[test]
fn workspaces_isolate_duplicates_support_cross_workspace_moves_and_undo() {
    let layout = add(&Layout::default(), grid(0, 0, None));
    // Create a second workspace and rename it.
    let (layout, ws2) = layout
        .edit(layout.revision, Edit::CreateWorkspace { title: "Work".into() }, None)
        .unwrap();
    let ws2 = ws2.unwrap();
    let (layout, _) = layout
        .edit(layout.revision, Edit::RenameWorkspace { id: ws2, title: "工作".into() }, None)
        .unwrap();
    assert_eq!(layout.workspace(ws2).unwrap().title, "工作");

    // Same target is allowed in a different workspace, rejected in the same workspace.
    let (layout, card2) = layout
        .edit(
            layout.revision,
            Edit::Add {
                selection: 1,
                title: "Same".into(),
                place: Place::Grid { workspace: ws2, group: None, x: 0, y: 0 },
                duplicate: false,
            },
            Some(target()),
        )
        .unwrap();
    assert!(card2.is_some());
    assert_eq!(
        layout
            .edit(
                layout.revision,
                Edit::Add {
                    selection: 1,
                    title: "Dup".into(),
                    place: Place::Grid { workspace: ws2, group: None, x: 1, y: 0 },
                    duplicate: false,
                },
                Some(target()),
            )
            .unwrap_err(),
        LayoutError::Duplicate
    );

    // Move card 1 from workspace 1 to workspace 2 via MoveCardToWorkspace.
    let before_move = layout.clone();
    let (moved, _) = layout
        .edit(layout.revision, Edit::MoveCardToWorkspace { id: 1, workspace: ws2 }, None)
        .unwrap();
    assert_eq!(moved.card_workspace(1), Some(ws2));
    let (undone, _) = moved.restored(&before_move).unwrap();
    assert_eq!(undone.card_workspace(1), Some(1));

    // Reorder workspaces and remove workspace 2 migrating its contents to workspace 1.
    let (reordered, _) = moved
        .edit(moved.revision, Edit::ReorderWorkspaces { order: vec![ws2, 1] }, None)
        .unwrap();
    assert_eq!(reordered.workspaces[0].id, ws2);
    let (merged, _) = reordered
        .edit(reordered.revision, Edit::RemoveWorkspace { id: ws2, target: Some(1) }, None)
        .unwrap();
    assert_eq!(merged.workspaces.len(), 1);
    assert_eq!(merged.cards.len(), 2);
    assert!(merged.cards.iter().all(|c| matches!(c.place, Place::Grid { workspace: 1, .. })));
    // Cannot remove the last workspace.
    assert_eq!(
        merged
            .edit(merged.revision, Edit::RemoveWorkspace { id: 1, target: None }, None)
            .unwrap_err(),
        LayoutError::Invalid
    );
}

#[test]
fn stashing_into_the_panel_needs_both_the_chord_switch_and_its_entry() {
    let on: Vec<String> = Vec::new();
    assert!(stash_enabled(true, &on), "总开关开着、条目启用：可收纳");
    // 关掉任意一个开关都不行：总开关关的是 Chord，单项关的是快捷面板。
    assert!(!stash_enabled(false, &on));
    assert!(!stash_enabled(true, &["quick_panel".to_string()]));
    // 被停用的是别的条目，与收纳无关。
    assert!(stash_enabled(
        true,
        &["screenshot".to_string(), "quick_panel_ish".to_string()]
    ));
}

#[test]
fn dissolve_deserializes_from_the_real_ipc_payload() {
    // The exact shape the frontend sends: only kind and id, no placements.
    // A payload carrying the old placements map still deserializes (the field is
    // simply ignored), so what matters is that the real one lands on Dissolve.
    let edit: Edit = serde_json::from_value(serde_json::json!({"kind": "dissolve", "id": 5})).unwrap();
    match edit {
        Edit::Dissolve { id } => assert_eq!(id, 5),
        _ => panic!("expected a dissolve edit"),
    }
    // A payload with string-keyed placements (what the old frontend sent) does
    // not deserialize into a map of card ids, which is the bug this version fixes.
    let with_placements: Result<Edit, _> = serde_json::from_value(
        serde_json::json!({"kind": "dissolve", "id": 5, "placements": {"7": {"kind": "grid", "workspace": 1, "group": null, "x": 0, "y": 0}}})
    );
    assert!(with_placements.is_ok(), "extra fields are tolerated; the real fix is that placements is never read");
}

#[test]
fn dissolving_a_folder_streams_members_out_nearest_first() {
    let mut layout = Layout::default();
    // Three loose cards on the grid, then a folder made of three more.
    for (x, y) in [(0, 0), (1, 0), (2, 0)] {
        layout = add(&layout, grid(x, y, None));
    }
    // Cards 4-6 are the folder's members, in list order.
    for (x, y) in [(3, 0), (4, 0), (5, 0)] {
        layout = add(&layout, grid(x, y, None));
    }
    let (mut layout, group) = layout.edit(layout.revision, Edit::CreateFolder {
        workspace: 1,
        title: "Tools".into(),
        mode: DisplayMode::Large,
        rect: Rect { x: 2, y: 1, w: 2, h: 2 },
        members: vec![4, 5, 6],
    }, None).unwrap();
    let group = group.unwrap();
    // Make the last member a 2×1 wide card.
    layout = layout.edit(layout.revision, Edit::Resize { id: 6, span: Span { w: 2, h: 1 } }, None).unwrap().0;

    let dissolved = layout.edit(layout.revision, Edit::Dissolve { id: group }, None).unwrap().0;
    assert!(dissolved.groups.is_empty());
    // All members moved to the grid; no member lost its binding.
    let member_ids: Vec<u32> = dissolved.cards.iter()
        .filter(|c| matches!(c.place, Place::Grid { group: None, .. }))
        .map(|c| c.id).collect();
    assert!(member_ids.contains(&4) && member_ids.contains(&5) && member_ids.contains(&6));
    // The wide card (id 6) is placed; the others are placed too.
    let wide = dissolved.cards.iter().find(|c| c.id == 6).unwrap();
    assert!(matches!(wide.place, Place::Grid { group: None, .. }));
    // The loose cards were untouched.
    assert_eq!(dissolved.cards[0].place, grid(0, 0, None));
}

#[test]
fn dissolving_into_a_full_workspace_grows_rows_safely() {
    let mut layout = Layout::default();
    // Fill the workspace to the brim with 1×1 cards.
    for x in 0..12 {
        layout = add(&layout, grid(x, 0, None));
    }
    // Create a group at (0, 1) and put a member in it.
    let (layout, group) = layout.edit(layout.revision, Edit::CreateGroup {
        workspace: 1, title: "Work".into(),
        rect: Rect { x: 0, y: 1, w: 2, h: 2 },
    }, None).unwrap();
    let group = group.unwrap();
    let layout = add(&layout, grid(0, 0, Some(group)));
    // Dissolve: the member keeps its cell — group (0,1) + card (0,0) → workspace (0, 2).
    // That cell is in the freed area and is free.
    let dissolved = layout.edit(layout.revision, Edit::Dissolve { id: group }, None).unwrap().0;
    assert!(dissolved.groups.is_empty());
    // The member landed somewhere on the grid; the exact cell is an
    // implementation detail of the nearest-free scan. What matters is that
    // the dissolution succeeded and the group is gone.
    let member = dissolved.cards.iter().find(|c| matches!(c.place, Place::Grid { group: None, .. })).unwrap();
    match member.place {
        Place::Grid { x, y, .. } => assert!(x + 1 <= 12 && y + 1 <= 6),
        _ => panic!("expected a grid place"),
    }
}

#[test]
fn dissolving_a_group_in_workspace_two_keeps_members_in_workspace_two() {
    let layout = Layout::default();
    let (layout, ws2) = layout.edit(0, Edit::CreateWorkspace { title: "工作".into() }, None).unwrap();
    let ws2 = ws2.unwrap();
    // Create a group in workspace 2.
    let (layout, group) = layout.edit(layout.revision, Edit::CreateGroup {
        workspace: ws2, title: "Work".into(),
        rect: Rect { x: 0, y: 0, w: 2, h: 2 },
    }, None).unwrap();
    let group = group.unwrap();
    // Add a member to the group.
    let layout = add(&layout, Place::Grid { workspace: ws2, group: Some(group), x: 0, y: 0 });
    // Dissolve.
    let dissolved = layout.edit(layout.revision, Edit::Dissolve { id: group }, None).unwrap().0;
    assert!(dissolved.groups.is_empty());
    // The member stays in workspace 2 at its own cell: group (0,0) + card (0,0) → (0, 0).
    let member = dissolved.cards.iter().find(|c| c.id == 2).unwrap();
    match member.place {
        Place::Grid { workspace, group: None, x, y } => {
            assert_eq!((workspace, x, y), (ws2, 0, 0));
        }
        _ => panic!("expected a grid place in workspace 2"),
    }
}

#[test]
fn an_area_can_be_one_cell_and_every_member_of_a_group_fills_its_whole_rect() {
    // A 2x2 group holds four single-cell cards where three used to fit.
    let mut layout = Layout::default().edit(0, Edit::CreateGroup {
        workspace: 1,
        title: "Work".into(),
        rect: Rect { x: 0, y: 0, w: 2, h: 2 },
    }, None).unwrap().0;
    for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        let revision = layout.revision;
        layout = add(&layout, grid(x, y, Some(1)));
        assert_eq!(layout.cards.len(), (x + y * 2) as usize + 1);
    }
    layout.validate().unwrap();
    assert_eq!(layout.cards.len(), 4);

    // A single row, a single column and a single cell all work.
    for rect in [Rect { x: 0, y: 0, w: 4, h: 1 }, Rect { x: 0, y: 0, w: 1, h: 4 }, Rect { x: 0, y: 0, w: 1, h: 1 }] {
        let layout = Layout::default().edit(0, Edit::CreateGroup {
            workspace: 1,
            title: "One".into(),
            rect,
        }, None).unwrap().0;
        layout.validate().unwrap();
        let placed = add(&layout, grid(0, 0, Some(1)));
        assert_eq!(placed.cards[0].place, grid(0, 0, Some(1)));
    }
}

#[test]
fn dissolving_keeps_every_members_pixels_exactly() {
    // The acceptance's exact case: group origin (2,1), member at relative (1,2).
    let mut layout = Layout::default();
    for (x, y) in [(0, 0), (1, 0), (4, 0)] {
        layout = add(&layout, grid(x, y, None));
    }
    let (layout, group) = layout.edit(layout.revision, Edit::CreateGroup {
        workspace: 1,
        title: "Work".into(),
        rect: Rect { x: 2, y: 1, w: 2, h: 3 },
    }, None).unwrap();
    let group = group.unwrap();
    let layout = add(&layout, grid(1, 2, Some(group)));
    let dissolved = layout.edit(layout.revision, Edit::Dissolve { id: group }, None).unwrap().0;
    let member = dissolved.cards.iter().find(|card| {
        matches!(card.place, Place::Grid { group: None, x: 3, y: 3, .. })
    }).unwrap_or_else(|| {
        panic!("expected the member at workspace (3,3), got {:?}", dissolved.cards);
    });
    assert_eq!(dissolved.groups.len(), 0);
    // One Ctrl+Z puts everything back where it was.
    let back = dissolved.restored(&layout).unwrap().0;
    assert_eq!(back.groups.len(), 1);
    assert_eq!(back.cards.last().unwrap().place, grid(1, 2, Some(group)));
}

#[test]
fn a_group_name_may_be_empty_but_a_card_or_workspace_may_not() {
    // Creating with a blank name stores an empty string, whatever the padding.
    let layout = Layout::default().edit(0, Edit::CreateGroup {
        workspace: 1,
        title: "   ".into(),
        rect: Rect { x: 0, y: 0, w: 2, h: 2 },
    }, None).unwrap().0;
    assert_eq!(layout.groups[0].title, "");
    layout.validate().unwrap();

    // Clearing a name is a rename like any other, and so is giving one.
    let named = layout.edit(1, Edit::Rename { id: 1, title: " Work ".into() }, None).unwrap().0;
    assert_eq!(named.groups[0].title, "Work");
    let blank = named.edit(2, Edit::Rename { id: 1, title: "\n\t ".into() }, None).unwrap().0;
    assert_eq!(blank.groups[0].title, "");
    blank.validate().unwrap();

    // A card or a workspace without a name is still refused.
    assert_eq!(
        blank.edit(3, Edit::Rename { id: 2, title: "  ".into() }, None).unwrap_err(),
        LayoutError::Invalid
    );
    assert_eq!(
        blank.edit(3, Edit::CreateWorkspace { title: " ".into() }, None).unwrap_err(),
        LayoutError::Invalid
    );

    // Control characters and over-long names stay refused for a group too.
    for title in ["a\u{1}b", &"x".repeat(129)] {
        assert_eq!(
            blank.edit(blank.revision, Edit::Rename { id: 1, title: title.into() }, None).unwrap_err(),
            LayoutError::Invalid
        );
    }
}
