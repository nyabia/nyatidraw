#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use nyatidraw_api::{ContentRootId, HistoryNodeId};
use nyatidraw_brush::RecordedStroke;
use nyatidraw_stroke::StrokeCommitId;

/// Temporary product policy until disk-paged history is implemented.
pub const HISTORY_LIMIT: usize = 128;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OperationRecord {
    Stroke {
        commit_id: StrokeCommitId,
        recorded: RecordedStroke,
    },
    StructuralChange,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HistoryNode {
    pub id: HistoryNodeId,
    pub parent: Option<HistoryNodeId>,
    pub timestamp_ns: u64,
    pub operation: OperationRecord,
    pub origin: nyatidraw_api::HistoryOrigin,
    pub before_root: ContentRootId,
    pub after_root: ContentRootId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryError {
    DuplicateNode(HistoryNodeId),
    ParentMismatch,
    BeforeRootMismatch,
    NothingToUndo,
    NothingToRedo,
    AmbiguousRedo { candidates: usize },
    UnknownRedoCandidate(HistoryNodeId),
    RedoBranchMismatch,
    CorruptCursor,
    MissingParent(HistoryNodeId),
    InitialRootMismatch(HistoryNodeId),
    ParentRootMismatch(HistoryNodeId),
    Cycle(HistoryNodeId),
    MissingCursor(HistoryNodeId),
    CursorRootMismatch,
}

/// Branch-preserving history DAG cursor over immutable content roots.
///
/// Node IDs are supplied by the caller and must be unique. The history does
/// not derive IDs from timestamps or traversal order; branch candidates are
/// always exposed in ascending `HistoryNodeId` order.
#[derive(Clone, Debug)]
pub struct History {
    initial_root: ContentRootId,
    current_root: ContentRootId,
    head: Option<HistoryNodeId>,
    nodes: BTreeMap<HistoryNodeId, HistoryNode>,
    children: BTreeMap<Option<HistoryNodeId>, BTreeSet<HistoryNodeId>>,
    preferred_redo: BTreeMap<Option<HistoryNodeId>, HistoryNodeId>,
}

impl History {
    /// Retains at most 128 operations, prioritizing the current undo path.
    /// Other connected branches fill remaining slots, newest child IDs first.
    /// Returns the old node that becomes the new non-undoable baseline.
    ///
    /// # Panics
    /// Panics only if private graph links violate the invariants checked by
    /// construction and append (a referenced node is absent).
    pub fn enforce_limit(&mut self) -> Option<HistoryNodeId> {
        if self.nodes.len() <= HISTORY_LIMIT {
            return None;
        }
        let mut keep = BTreeSet::new();
        let mut cursor = self.head;
        let mut oldest = None;
        while let Some(id) = cursor {
            if keep.len() == HISTORY_LIMIT {
                break;
            }
            keep.insert(id);
            oldest = Some(id);
            cursor = self.nodes[&id].parent;
        }
        let baseline = cursor;
        if baseline.is_some() {
            let node = self
                .nodes
                .get_mut(&oldest.expect("nonempty retained path"))
                .expect("validated graph");
            self.initial_root = node.before_root;
            node.parent = None;
        } else {
            let mut pending = std::collections::VecDeque::from([None]);
            while let Some(parent) = pending.pop_front() {
                if let Some(children) = self.children.get(&parent) {
                    for id in children.iter().rev().copied() {
                        if keep.contains(&id) || keep.len() < HISTORY_LIMIT {
                            keep.insert(id);
                            pending.push_back(Some(id));
                        }
                    }
                }
            }
        }
        self.nodes.retain(|id, _| keep.contains(id));
        self.children.clear();
        for node in self.nodes.values() {
            self.children
                .entry(node.parent)
                .or_default()
                .insert(node.id);
        }
        self.preferred_redo.retain(|parent, child| {
            self.children
                .get(parent)
                .is_some_and(|children| children.contains(child))
        });
        baseline
    }

    pub fn nodes(&self) -> impl Iterator<Item = &HistoryNode> {
        self.nodes.values()
    }

    #[must_use]
    pub fn new(initial_root: ContentRootId) -> Self {
        Self {
            initial_root,
            current_root: initial_root,
            head: None,
            nodes: BTreeMap::new(),
            children: BTreeMap::new(),
            preferred_redo: BTreeMap::new(),
        }
    }

    /// Reconstructs a complete persisted history graph at `head`.
    ///
    /// The caller supplies a bounded collection of decoded nodes. Every node
    /// is retained, including children outside the cursor's ancestry, so redo
    /// branches remain selectable after reopening.
    ///
    /// # Errors
    ///
    /// Returns an error when identifiers repeat, a parent is missing, root
    /// transitions do not join, a cycle exists, or the requested cursor does
    /// not match the reconstructed graph.
    pub fn from_persisted(
        initial_root: ContentRootId,
        head: Option<HistoryNodeId>,
        nodes: impl IntoIterator<Item = HistoryNode>,
    ) -> Result<Self, HistoryError> {
        let mut node_map = BTreeMap::new();
        for node in nodes {
            let id = node.id;
            if node_map.insert(id, node).is_some() {
                return Err(HistoryError::DuplicateNode(id));
            }
        }

        let mut children = BTreeMap::new();
        for node in node_map.values() {
            match node.parent {
                Some(parent) => {
                    let parent_node = node_map
                        .get(&parent)
                        .ok_or(HistoryError::MissingParent(node.id))?;
                    if parent_node.after_root != node.before_root {
                        return Err(HistoryError::ParentRootMismatch(node.id));
                    }
                }
                None if node.before_root != initial_root => {
                    return Err(HistoryError::InitialRootMismatch(node.id));
                }
                None => {}
            }
            children
                .entry(node.parent)
                .or_insert_with(BTreeSet::new)
                .insert(node.id);
        }

        for start in node_map.keys().copied() {
            let mut seen = BTreeSet::new();
            let mut cursor = Some(start);
            while let Some(id) = cursor {
                if !seen.insert(id) {
                    return Err(HistoryError::Cycle(id));
                }
                cursor = node_map.get(&id).ok_or(HistoryError::CorruptCursor)?.parent;
            }
        }

        let current_root = match head {
            Some(id) => node_map
                .get(&id)
                .map(|node| node.after_root)
                .ok_or(HistoryError::MissingCursor(id))?,
            None => initial_root,
        };
        Ok(Self {
            initial_root,
            current_root,
            head,
            nodes: node_map,
            children,
            preferred_redo: BTreeMap::new(),
        })
    }

    /// Appends one materialized operation and advances the current root.
    ///
    /// # Errors
    ///
    /// Returns an error when the node does not extend the current head/root or
    /// reuses an existing identifier.
    pub fn append(&mut self, node: HistoryNode) -> Result<(), HistoryError> {
        if self.nodes.contains_key(&node.id) {
            return Err(HistoryError::DuplicateNode(node.id));
        }
        if node.parent != self.head {
            return Err(HistoryError::ParentMismatch);
        }
        if node.before_root != self.current_root {
            return Err(HistoryError::BeforeRootMismatch);
        }
        let id = node.id;
        let parent = node.parent;
        self.current_root = node.after_root;
        self.head = Some(id);
        self.nodes.insert(id, node);
        self.children.entry(parent).or_default().insert(id);
        self.preferred_redo.insert(parent, id);
        Ok(())
    }

    /// Moves to the parent root while retaining the node for redo.
    ///
    /// # Errors
    ///
    /// Returns `NothingToUndo` at the initial root or `CorruptCursor` if the
    /// in-memory cursor invariant has been violated.
    pub fn undo(&mut self) -> Result<ContentRootId, HistoryError> {
        let head = self.head.ok_or(HistoryError::NothingToUndo)?;
        let node = self.nodes.get(&head).ok_or(HistoryError::CorruptCursor)?;
        self.current_root = node.before_root;
        self.head = node.parent;
        self.preferred_redo.insert(self.head, head);
        Ok(self.current_root)
    }

    /// Returns the child branches available from the current cursor.
    ///
    /// IDs are sorted ascending, independent of insertion or traversal order.
    #[must_use]
    pub fn redo_candidates(&self) -> Vec<HistoryNodeId> {
        self.redo_candidates_after(None).collect()
    }

    /// Iterates direct children in stable ID order without allocating the
    /// whole branch set. Callers can take a bounded page for UI projection.
    pub fn redo_candidates_after(
        &self,
        after: Option<HistoryNodeId>,
    ) -> impl Iterator<Item = HistoryNodeId> + '_ {
        use std::ops::Bound::{Excluded, Unbounded};
        self.children
            .get(&self.head)
            .into_iter()
            .flat_map(move |children| {
                children.range((after.map_or(Unbounded, Excluded), Unbounded))
            })
            .copied()
    }

    /// Reapplies the last visited child, or the only available child branch.
    /// Preferences are session navigation state, not persisted artwork history.
    ///
    /// # Errors
    ///
    /// Returns `NothingToRedo` when no child exists and `AmbiguousRedo` when
    /// no child has been visited in this session and selection must be explicit.
    pub fn redo(&mut self) -> Result<ContentRootId, HistoryError> {
        if let Some(candidate) = self.preferred_redo.get(&self.head).copied() {
            return self.redo_to(candidate);
        }
        let candidates = self.redo_candidates();
        match candidates.as_slice() {
            [] => Err(HistoryError::NothingToRedo),
            [candidate] => self.redo_to(*candidate),
            _ => Err(HistoryError::AmbiguousRedo {
                candidates: candidates.len(),
            }),
        }
    }

    /// Advances to one explicitly selected child branch.
    ///
    /// # Errors
    ///
    /// Returns an error when `candidate` is not a direct child of the current
    /// head or its stored root transition no longer matches the cursor.
    pub fn redo_to(&mut self, candidate: HistoryNodeId) -> Result<ContentRootId, HistoryError> {
        if !self
            .children
            .get(&self.head)
            .is_some_and(|children| children.contains(&candidate))
        {
            return Err(HistoryError::UnknownRedoCandidate(candidate));
        }
        let node = self
            .nodes
            .get(&candidate)
            .ok_or(HistoryError::CorruptCursor)?;
        if node.parent != self.head || node.before_root != self.current_root {
            return Err(HistoryError::RedoBranchMismatch);
        }
        self.current_root = node.after_root;
        self.preferred_redo.insert(self.head, candidate);
        self.head = Some(candidate);
        Ok(self.current_root)
    }

    #[must_use]
    pub const fn current_root(&self) -> ContentRootId {
        self.current_root
    }

    #[must_use]
    pub const fn initial_root(&self) -> ContentRootId {
        self.initial_root
    }

    #[must_use]
    pub const fn head(&self) -> Option<HistoryNodeId> {
        self.head
    }

    #[must_use]
    pub fn node(&self, id: HistoryNodeId) -> Option<&HistoryNode> {
        self.nodes.get(&id)
    }

    #[must_use]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: u128, parent: Option<u128>, before: u128, after: u128) -> HistoryNode {
        HistoryNode {
            origin: nyatidraw_api::HistoryOrigin::Editor,
            id: HistoryNodeId(id),
            parent: parent.map(HistoryNodeId),
            timestamp_ns: u64::try_from(id).unwrap_or(u64::MAX),
            operation: OperationRecord::StructuralChange,
            before_root: ContentRootId(before),
            after_root: ContentRootId(after),
        }
    }

    #[test]
    fn branch_selection_preserves_all_roots_and_rejects_invalid_transitions() {
        let mut history = History::new(ContentRootId(10));
        history.append(node(1, None, 10, 20)).expect("first node");
        history
            .append(node(2, Some(1), 20, 30))
            .expect("second node");
        assert_eq!(history.undo(), Ok(ContentRootId(20)));
        history
            .append(node(3, Some(1), 20, 40))
            .expect("new branch");
        assert_eq!(history.undo(), Ok(ContentRootId(20)));
        assert_eq!(
            history.redo_candidates(),
            vec![HistoryNodeId(2), HistoryNodeId(3)],
            "caller-provided IDs define deterministic branch order"
        );
        assert_eq!(history.redo(), Ok(ContentRootId(40)));
        assert_eq!(history.undo(), Ok(ContentRootId(20)));
        assert_eq!(history.redo_to(HistoryNodeId(2)), Ok(ContentRootId(30)));
        assert_eq!(history.undo(), Ok(ContentRootId(20)));
        assert_eq!(history.redo_to(HistoryNodeId(3)), Ok(ContentRootId(40)));
        assert_eq!(history.node_count(), 3, "both redo branches remain stored");
        assert!(history.node(HistoryNodeId(2)).is_some());
        assert_eq!(
            history.append(node(3, Some(3), 40, 50)),
            Err(HistoryError::DuplicateNode(HistoryNodeId(3)))
        );
        assert_eq!(
            history.append(node(4, Some(1), 40, 50)),
            Err(HistoryError::ParentMismatch)
        );
        assert_eq!(
            history.append(node(4, Some(3), 999, 50)),
            Err(HistoryError::BeforeRootMismatch)
        );
    }

    #[test]
    fn repeated_undo_redo_preserves_branch_choices_even_for_equal_roots() {
        let nodes = [
            node(1, None, 10, 10),
            node(2, Some(1), 10, 10),
            node(3, Some(1), 10, 10),
            node(4, Some(3), 10, 10),
            node(5, Some(3), 10, 10),
        ];
        let mut history =
            History::from_persisted(ContentRootId(10), Some(HistoryNodeId(5)), nodes.clone())
                .expect("reopened metadata branches");
        for expected in [Some(3), Some(1), None] {
            history.undo().unwrap();
            assert_eq!(history.head(), expected.map(HistoryNodeId));
        }
        for expected in [1, 3, 5] {
            assert_eq!(history.redo(), Ok(ContentRootId(10)));
            assert_eq!(history.head(), Some(HistoryNodeId(expected)));
        }
        history.undo().unwrap();
        history.redo_to(HistoryNodeId(4)).unwrap();
        history.undo().unwrap();
        history.redo().unwrap();
        assert_eq!(history.head(), Some(HistoryNodeId(4)));
        assert_eq!(history.nodes().cloned().collect::<Vec<_>>(), nodes);

        let mut reopened =
            History::from_persisted(ContentRootId(10), Some(HistoryNodeId(1)), nodes).unwrap();
        assert_eq!(
            reopened.redo(),
            Err(HistoryError::AmbiguousRedo { candidates: 2 })
        );
    }

    #[test]
    fn retention_removes_navigation_preferences_to_discarded_nodes() {
        let mut history = History::new(ContentRootId(10));
        for id in 1..=130 {
            history
                .append(node(id, history.head().map(|head| head.0), 10, 10))
                .unwrap();
        }
        assert_eq!(history.enforce_limit(), Some(HistoryNodeId(2)));
        assert_eq!(history.node_count(), HISTORY_LIMIT);
        assert!(history.preferred_redo.iter().all(|(parent, child)| {
            history
                .children
                .get(parent)
                .is_some_and(|children| children.contains(child))
        }));
        for _ in 0..HISTORY_LIMIT {
            history.undo().unwrap();
        }
        for expected in 3..=130 {
            history.redo().unwrap();
            assert_eq!(history.head(), Some(HistoryNodeId(expected)));
        }
    }
}
