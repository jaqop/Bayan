//! M46: named layouts — a saved split tree plus each pane's command and
//! folder, so a working arrangement comes back in one palette row. Pure
//! data: applying spawns through the same pane/tab spawn paths a new tab
//! uses, and every folder passes `accept_local_cwd` again at apply time.

use crate::layout::Node;

/// Most named layouts kept; the oldest drops off the top.
pub const CAP: usize = 16;
/// Most panes in one tab, live, restored or saved here. Each is a shell
/// process, so this is a bound on a typo or a tampered file; a split by hand
/// is refused earlier, when the pane is too small (`Node::split_to_fit`).
pub const PANES_CAP: usize = 16;
const NAME_CAP: usize = 64;
const COMMAND_CAP: usize = 4096;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SavedPane {
    pub command: String,
    pub cwd: Option<String>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Layout {
    pub name: String,
    pub tree: Node,
    pub panes: Vec<SavedPane>,
}

/// Leaves of a tree, in stored order — must equal the pane count.
pub fn leaf_count(node: &Node) -> usize {
    match node {
        Node::Leaf(_) => 1,
        Node::Split { children, .. } => children.iter().map(leaf_count).sum(),
    }
}

/// Sanitize and bound a capture; `None` when the name is empty, the pane
/// list is out of bounds, or the tree does not describe exactly those panes.
pub fn capture(name: &str, tree: &Node, panes: Vec<SavedPane>) -> Option<Layout> {
    let name: String = crate::issues::clean(name.trim())
        .chars()
        .take(NAME_CAP)
        .collect();
    if name.is_empty() || panes.is_empty() || panes.len() > PANES_CAP {
        return None;
    }
    if leaf_count(tree) != panes.len() {
        return None;
    }
    let panes = panes
        .into_iter()
        .map(|p| SavedPane {
            command: crate::issues::clean(&p.command)
                .chars()
                .take(COMMAND_CAP)
                .collect(),
            cwd: p.cwd.and_then(|c| crate::term::accept_local_cwd(&c)),
        })
        .collect();
    Some(Layout {
        name,
        tree: tree.clone(),
        panes,
    })
}

/// Replace by name, keep the newest `CAP`.
pub fn upsert(list: &mut Vec<Layout>, layout: Layout) {
    list.retain(|l| l.name != layout.name);
    list.push(layout);
    if list.len() > CAP {
        list.remove(0);
    }
}

pub fn remove(list: &mut Vec<Layout>, name: &str) {
    list.retain(|l| l.name != name);
}

/// The layouts a window starts with. An administrator window gets none: the
/// file holds command lines, and a standard-user process can write it. A
/// layout saved in that window lives in its memory only.
pub fn load_startup(elevated: bool, path: &std::path::Path) -> Vec<Layout> {
    if elevated {
        return Vec::new();
    }
    load(path)
}

/// Bounded load: a corrupt or oversized file yields nothing, never a panic.
/// A corrupt one is moved to `layouts.json.bad`, because the next layout
/// saved would be written over it.
pub fn load(path: &std::path::Path) -> Vec<Layout> {
    let _ = crate::persist::set_aside_unless(path, |text| {
        serde_json::from_str::<Vec<Layout>>(text).is_ok()
    });
    read(path).unwrap_or_default()
}

/// The layouts in the file now. `None` when there is no file that reads.
pub fn read(path: &std::path::Path) -> Option<Vec<Layout>> {
    let bytes = std::fs::read(path).ok()?;
    let list: Vec<Layout> = serde_json::from_str(crate::persist::text(&bytes)?).ok()?;
    let list = list
        .into_iter()
        .filter(|l| {
            !l.name.is_empty()
                && !l.panes.is_empty()
                && l.panes.len() <= PANES_CAP
                && leaf_count(&l.tree) == l.panes.len()
        })
        .take(CAP)
        .collect();
    Some(list)
}

pub fn save(path: &std::path::Path, list: &[Layout]) -> std::io::Result<()> {
    crate::persist::write(path, &serde_json::to_vec_pretty(list).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_does_not_parse_is_kept_aside() {
        let dir = std::env::temp_dir().join(format!("bayan-layouts-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("layouts.json");
        let good = capture("work", &Node::single(), vec![pane("pwsh")]).unwrap();
        let json = serde_json::to_string(&vec![good]).unwrap();
        // a BOM, as Notepad writes it, is not damage
        std::fs::write(&path, format!("\u{feff}{json}")).unwrap();
        assert_eq!(load(&path).len(), 1);
        for damaged in [json.replace(']', ",]").into_bytes(), vec![0xff, 0xfe, 0x5b]] {
            std::fs::write(&path, &damaged).unwrap();
            assert!(load(&path).is_empty());
            assert!(!path.exists());
            assert_eq!(
                std::fs::read(dir.join("layouts.json.bad")).unwrap(),
                damaged
            );
        }
        assert!(load(&path).is_empty(), "no file is an empty list");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn pane(cmd: &str) -> SavedPane {
        SavedPane {
            command: cmd.into(),
            cwd: None,
        }
    }

    #[test]
    fn capture_sanitizes_and_bounds() {
        let tree = Node::single();
        let ok = capture("  my\u{202e} layout  ", &tree, vec![pane("pwsh")]).expect("capture");
        assert_eq!(ok.name, "my layout");
        assert!(capture("", &tree, vec![pane("pwsh")]).is_none());
        assert!(capture("x", &tree, vec![]).is_none());
        assert!(capture("x", &tree, vec![pane("a"); PANES_CAP + 1]).is_none());
        // tree describes two leaves but only one pane was handed over
        let two = Node::Split {
            axis: crate::Orientation::Row,
            children: vec![Node::Leaf(0), Node::Leaf(1)],
            weights: vec![1.0, 1.0],
        };
        assert!(capture("x", &two, vec![pane("a")]).is_none());
        assert_eq!(leaf_count(&two), 2);
        // a remote folder never survives a capture
        let remote = capture(
            "x",
            &tree,
            vec![SavedPane {
                command: "pwsh".into(),
                cwd: Some(r"\\server\share".into()),
            }],
        )
        .expect("capture");
        assert_eq!(remote.panes[0].cwd, None);
    }

    #[test]
    fn upsert_replaces_by_name_and_caps() {
        let mut list = Vec::new();
        for i in 0..(CAP + 2) {
            upsert(
                &mut list,
                capture(&format!("l{i}"), &Node::single(), vec![pane("pwsh")]).unwrap(),
            );
        }
        assert_eq!(list.len(), CAP);
        assert_eq!(list[0].name, "l2");
        upsert(
            &mut list,
            capture("l3", &Node::single(), vec![pane("cmd")]).unwrap(),
        );
        assert_eq!(list.len(), CAP);
        assert_eq!(list.last().unwrap().panes[0].command, "cmd");
        remove(&mut list, "l3");
        assert!(list.iter().all(|l| l.name != "l3"));
    }

    #[test]
    fn load_save_round_trip_and_corrupt_file() {
        let dir = std::env::temp_dir().join(format!("bayan_layouts_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("layouts.json");
        let list = vec![capture("work", &Node::single(), vec![pane("pwsh")]).unwrap()];
        save(&path, &list).unwrap();
        assert_eq!(load(&path), list);
        assert_eq!(load_startup(false, &path), list);
        assert!(
            load_startup(true, &path).is_empty(),
            "an administrator window runs no command from this file"
        );
        std::fs::write(&path, b"{ not json").unwrap();
        assert!(load(&path).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
