//! Nominal type graph analysis: strongly connected components, finite inhabitation,
//! and bounded declaration depth.
//!
//! Every pass is strictly iterative and runs in linear time ($O(|V| + |T|)$ in the number
//! of user type definitions and `TypeRef` AST nodes), with no native recursion over
//! nominal chains or nested type references.

use alloc::vec;
use alloc::vec::Vec;

use crate::types::{TypeDef, TypeId, TypeRef, TypeTable, USER_TYPE_START};

/// Result of analyzing the nominal type graph of a [`TypeTable`]'s definitions.
///
/// A nominal type participates in an *unproductive cycle* when it lies on at least one
/// cycle in the nominal reference graph (`is_cyclic`) and has no finite ground value
/// (`!is_finite`). Acyclic uninhabited types (such as an empty `enum Empty {}` or a record
/// referencing one) are **not** flagged as unproductive cycles, preserving v1.x
/// compatibility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeGraph {
    /// Strongly connected components in reverse topological order (dependencies first).
    /// Each component's member indices are sorted in ascending declaration order.
    sccs: Vec<Vec<usize>>,
    /// Index into `sccs` for each user type.
    scc_of: Vec<usize>,
    /// Whether user type `i` participates in at least one cycle (direct or indirect).
    cyclic: Vec<bool>,
    /// Whether user type `i` can reach any cyclic user type (including itself).
    reaches_cycle: Vec<bool>,
    /// Whether user type `i` has at least one finite ground value (least fixed point).
    finite: Vec<bool>,
    /// Depth contributed when referencing user type `i` inside a [`TypeRef`]: exact
    /// expanded depth for acyclic types, and `1` for cyclic types.
    ref_depths: Vec<u32>,
    /// Declaration depth of user type `i` (`1 + max` member depth, treating cyclic
    /// nominal references as depth `1`).
    decl_depths: Vec<u32>,
}

impl TypeGraph {
    /// Analyze the nominal type definitions in `defs`.
    #[allow(clippy::too_many_lines)]
    pub fn analyze(defs: &[TypeDef]) -> Self {
        let n = defs.len();

        // Pass 1: build deduplicated nominal adjacency lists (preserving declaration order)
        // and detect direct self-loops.
        let mut adj: Vec<Vec<usize>> = Vec::with_capacity(n);
        let mut has_self_loop = vec![false; n];
        let mut seen_mark: Vec<Option<usize>> = vec![None; n];
        let mut ref_stack: Vec<&TypeRef> = Vec::new();
        for (u, def) in defs.iter().enumerate() {
            let mut edges = Vec::new();
            for_each_member_type(def, |ty| {
                ref_stack.push(ty);
                while let Some(cur) = ref_stack.pop() {
                    match cur {
                        TypeRef::Unit
                        | TypeRef::Bool
                        | TypeRef::Int
                        | TypeRef::Float
                        | TypeRef::String => {}
                        TypeRef::List(inner) | TypeRef::Option(inner) | TypeRef::Map(_, inner) => {
                            ref_stack.push(inner);
                        }
                        TypeRef::Result(ok, err) => {
                            ref_stack.push(err);
                            ref_stack.push(ok);
                        }
                        TypeRef::Record(id) | TypeRef::Enum(id) => {
                            if let Some(v) = user_type_index(*id, n) {
                                if v == u
                                    && let Some(slot) = has_self_loop.get_mut(u)
                                {
                                    *slot = true;
                                }
                                if seen_mark.get(v).copied().flatten() != Some(u) {
                                    if let Some(slot) = seen_mark.get_mut(v) {
                                        *slot = Some(u);
                                    }
                                    edges.push(v);
                                }
                            }
                        }
                    }
                }
            });
            adj.push(edges);
        }

        // Pass 2: iterative Tarjan SCC (emits components in reverse topological order).
        let (sccs, scc_of) = tarjan_scc(n, &adj);

        let mut cyclic = vec![false; n];
        for comp in &sccs {
            let multi = comp.len() > 1;
            for &u in comp {
                if (multi || has_self_loop.get(u).copied().unwrap_or(false))
                    && let Some(slot) = cyclic.get_mut(u)
                {
                    *slot = true;
                }
            }
        }

        // Pass 3: linear-time least-fixed-point finite inhabitation.
        let finite = compute_finite_inhabitation(defs);

        // Pass 4: bottom-up reachability of cycles and declaration/reference depths.
        let mut reaches_cycle = vec![false; n];
        let mut ref_depths = vec![1_u32; n];
        let mut decl_depths = vec![1_u32; n];

        for comp in &sccs {
            let is_cyclic_scc = comp.len() > 1
                || comp
                    .first()
                    .is_some_and(|&u| has_self_loop.get(u).copied().unwrap_or(false));
            if is_cyclic_scc {
                for &u in comp {
                    if let Some(slot) = reaches_cycle.get_mut(u) {
                        *slot = true;
                    }
                    if let Some(slot) = ref_depths.get_mut(u) {
                        *slot = 1;
                    }
                }
                for &u in comp {
                    let depth = def_decl_depth(defs.get(u), &ref_depths);
                    if let Some(slot) = decl_depths.get_mut(u) {
                        *slot = depth;
                    }
                }
            } else if let Some(&u) = comp.first() {
                let child_reaches = adj.get(u).is_some_and(|edges| {
                    edges
                        .iter()
                        .any(|&v| reaches_cycle.get(v).copied().unwrap_or(false))
                });
                if let Some(slot) = reaches_cycle.get_mut(u) {
                    *slot = child_reaches;
                }
                let depth = def_decl_depth(defs.get(u), &ref_depths);
                if let Some(slot) = ref_depths.get_mut(u) {
                    *slot = depth;
                }
                if let Some(slot) = decl_depths.get_mut(u) {
                    *slot = depth;
                }
            }
        }

        Self {
            sccs,
            scc_of,
            cyclic,
            reaches_cycle,
            finite,
            ref_depths,
            decl_depths,
        }
    }

    /// Analyze the user types stored in `table`.
    pub fn analyze_table(table: &TypeTable) -> Self {
        Self::analyze(table.defs())
    }

    /// Number of user types covered by this analysis.
    pub const fn len(&self) -> usize {
        self.cyclic.len()
    }

    /// Whether the analyzed type table has no user types.
    pub const fn is_empty(&self) -> bool {
        self.cyclic.is_empty()
    }

    /// User type table index for `id`, if it refers to an analyzed user type.
    pub fn index(&self, id: TypeId) -> Option<usize> {
        user_type_index(id, self.cyclic.len())
    }

    /// Whether user type `idx` participates in a nominal cycle (direct or indirect).
    pub fn is_cyclic_index(&self, idx: usize) -> bool {
        self.cyclic.get(idx).copied().unwrap_or(false)
    }

    /// Whether user type `id` participates in a nominal cycle (direct or indirect).
    pub fn is_cyclic(&self, id: TypeId) -> bool {
        self.index(id).is_some_and(|idx| self.is_cyclic_index(idx))
    }

    /// Whether user type `idx` can reach any cyclic user type (including itself).
    pub fn reaches_cycle_index(&self, idx: usize) -> bool {
        self.reaches_cycle.get(idx).copied().unwrap_or(false)
    }

    /// Whether user type `id` can reach any cyclic user type (including itself).
    pub fn reaches_cycle(&self, id: TypeId) -> bool {
        self.index(id)
            .is_some_and(|idx| self.reaches_cycle_index(idx))
    }

    /// Whether user type `idx` has at least one finite ground value.
    pub fn is_finite_index(&self, idx: usize) -> bool {
        self.finite.get(idx).copied().unwrap_or(false)
    }

    /// Whether user type `id` has at least one finite ground value.
    pub fn is_finite(&self, id: TypeId) -> bool {
        self.index(id).is_some_and(|idx| self.is_finite_index(idx))
    }

    /// Whether user type `idx` is part of an unproductive (impossible) cycle.
    pub fn is_unproductive_index(&self, idx: usize) -> bool {
        self.is_cyclic_index(idx) && !self.is_finite_index(idx)
    }

    /// Whether user type `id` is part of an unproductive (impossible) cycle.
    pub fn is_unproductive(&self, id: TypeId) -> bool {
        self.index(id)
            .is_some_and(|idx| self.is_unproductive_index(idx))
    }

    /// All user type indices that belong to unproductive cycles, in declaration order.
    pub fn unproductive_indices(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.len()).filter(|&idx| self.is_unproductive_index(idx))
    }

    /// Strongly connected components in reverse topological order (dependencies first).
    pub fn sccs(&self) -> &[Vec<usize>] {
        &self.sccs
    }

    /// Index of the strongly connected component containing user type `idx`.
    pub fn scc_of(&self, idx: usize) -> Option<usize> {
        self.scc_of.get(idx).copied()
    }

    /// Sorted member indices of the strongly connected component containing user type `idx`.
    pub fn scc_members(&self, idx: usize) -> &[usize] {
        self.scc_of(idx)
            .and_then(|scc| self.sccs.get(scc))
            .map_or(&[], Vec::as_slice)
    }

    /// Declaration depth of user type `idx` (`1 + max` member depth, treating cyclic
    /// references as depth `1`).
    pub fn decl_depth(&self, idx: usize) -> Option<u32> {
        self.decl_depths.get(idx).copied()
    }

    /// Depth contributed when user type `idx` is referenced from another type (`1` for
    /// cyclic types, exact expanded depth for acyclic types).
    pub fn ref_depth(&self, idx: usize) -> Option<u32> {
        self.ref_depths.get(idx).copied()
    }

    /// Exact expanded depth of a purely acyclic user type (`None` if it reaches any cycle).
    pub fn acyclic_depth(&self, idx: usize) -> Option<u32> {
        if self.reaches_cycle_index(idx) {
            None
        } else {
            self.decl_depth(idx)
        }
    }

    /// Effective nesting depth of `ty`, expanding acyclic nominal references and treating
    /// cyclic nominal references as depth `1` (always `>=` syntactic depth).
    pub fn type_ref_depth(&self, ty: &TypeRef) -> u32 {
        type_ref_depth_with(ty, &self.ref_depths)
    }
}

/// Index of user type `id` within a `TypeDef` slice of length `def_count`.
fn user_type_index(id: TypeId, def_count: usize) -> Option<usize> {
    let idx = usize::from(id.0.checked_sub(USER_TYPE_START)?);
    (idx < def_count).then_some(idx)
}

/// Visit every field type (record) or variant payload type (enum) of `def` in source order.
fn for_each_member_type<'a>(def: &'a TypeDef, mut visit: impl FnMut(&'a TypeRef)) {
    match def {
        TypeDef::Record { fields, .. } => {
            for field in fields {
                visit(&field.ty);
            }
        }
        TypeDef::Enum { variants, .. } => {
            for variant in variants {
                for ty in &variant.payload {
                    visit(ty);
                }
            }
        }
    }
}

/// Iterative Tarjan SCC returning `(sccs_in_reverse_topo_order, scc_of)`.
fn tarjan_scc(n: usize, adj: &[Vec<usize>]) -> (Vec<Vec<usize>>, Vec<usize>) {
    let mut index: Vec<Option<usize>> = vec![None; n];
    let mut lowlink: Vec<usize> = vec![0; n];
    let mut on_stack: Vec<bool> = vec![false; n];
    let mut tarjan_stack: Vec<usize> = Vec::new();
    let mut call_stack: Vec<(usize, usize)> = Vec::new();
    let mut sccs: Vec<Vec<usize>> = Vec::new();
    let mut scc_of: Vec<usize> = vec![0; n];
    let mut next_index: usize = 0;

    for start in 0..n {
        if index.get(start).copied().flatten().is_some() {
            continue;
        }
        if let Some(slot) = index.get_mut(start) {
            *slot = Some(next_index);
        }
        if let Some(slot) = lowlink.get_mut(start) {
            *slot = next_index;
        }
        next_index = next_index.saturating_add(1);
        tarjan_stack.push(start);
        if let Some(slot) = on_stack.get_mut(start) {
            *slot = true;
        }
        call_stack.push((start, 0));

        while let Some(&(u, cursor)) = call_stack.last() {
            let next_neighbor = adj.get(u).and_then(|edges| edges.get(cursor)).copied();
            if let Some(v) = next_neighbor {
                if let Some(top) = call_stack.last_mut() {
                    top.1 = cursor.saturating_add(1);
                }
                if index.get(v).copied().flatten().is_none() {
                    if let Some(slot) = index.get_mut(v) {
                        *slot = Some(next_index);
                    }
                    if let Some(slot) = lowlink.get_mut(v) {
                        *slot = next_index;
                    }
                    next_index = next_index.saturating_add(1);
                    tarjan_stack.push(v);
                    if let Some(slot) = on_stack.get_mut(v) {
                        *slot = true;
                    }
                    call_stack.push((v, 0));
                } else if on_stack.get(v).copied().unwrap_or(false)
                    && let Some(v_idx) = index.get(v).copied().flatten()
                    && let Some(u_low) = lowlink.get_mut(u)
                {
                    *u_low = (*u_low).min(v_idx);
                }
            } else {
                call_stack.pop();
                let u_low = lowlink.get(u).copied().unwrap_or(0);
                if let Some(&(parent, _)) = call_stack.last()
                    && let Some(p_low) = lowlink.get_mut(parent)
                {
                    *p_low = (*p_low).min(u_low);
                }
                if index.get(u).copied().flatten() == Some(u_low) {
                    let scc_id = sccs.len();
                    let mut comp = Vec::new();
                    while let Some(w) = tarjan_stack.pop() {
                        if let Some(slot) = on_stack.get_mut(w) {
                            *slot = false;
                        }
                        if let Some(slot) = scc_of.get_mut(w) {
                            *slot = scc_id;
                        }
                        comp.push(w);
                        if w == u {
                            break;
                        }
                    }
                    comp.sort_unstable();
                    sccs.push(comp);
                }
            }
        }
    }

    (sccs, scc_of)
}

/// Finite-inhabitation dependency of one [`TypeRef`].
#[derive(Clone, Copy)]
enum RefDep {
    /// Always has a finite value (scalar, `List`, `Map`, `Option`, or `Result` with a finite branch).
    TriviallyFinite,
    /// Finite once the given inhabitation-graph node becomes finite.
    Node(usize),
    /// References only invalid/dangling `TypeId`s.
    Impossible,
}

/// Horn / AND-OR graph for computing the least fixed point of finite type inhabitation.
struct InhabGraph {
    satisfied: Vec<bool>,
    remaining: Vec<usize>,
    dependents: Vec<Vec<usize>>,
    queue: Vec<usize>,
}

impl InhabGraph {
    fn new(user_count: usize) -> Self {
        Self {
            satisfied: vec![false; user_count],
            remaining: vec![0; user_count],
            dependents: vec![Vec::new(); user_count],
            queue: Vec::new(),
        }
    }

    fn add_node(&mut self, rem: usize) -> usize {
        let id = self.satisfied.len();
        self.satisfied.push(false);
        self.remaining.push(rem);
        self.dependents.push(Vec::new());
        id
    }

    fn mark_satisfied(&mut self, id: usize) {
        if self.satisfied.get(id).copied() == Some(false) {
            if let Some(slot) = self.satisfied.get_mut(id) {
                *slot = true;
            }
            self.queue.push(id);
        }
    }

    fn add_edge(&mut self, child: usize, parent: usize) {
        if let Some(list) = self.dependents.get_mut(child) {
            list.push(parent);
        }
    }

    /// Lower a `TypeRef` to its finite-inhabitation dependency.
    fn lower_type_ref<'a>(
        &mut self,
        ty: &'a TypeRef,
        user_count: usize,
        stack: &mut Vec<&'a TypeRef>,
        leaves: &mut Vec<usize>,
    ) -> RefDep {
        stack.clear();
        leaves.clear();
        stack.push(ty);
        while let Some(cur) = stack.pop() {
            match cur {
                TypeRef::Unit
                | TypeRef::Bool
                | TypeRef::Int
                | TypeRef::Float
                | TypeRef::String
                | TypeRef::List(_)
                | TypeRef::Map(_, _)
                | TypeRef::Option(_) => return RefDep::TriviallyFinite,
                TypeRef::Result(ok, err) => {
                    stack.push(err);
                    stack.push(ok);
                }
                TypeRef::Record(id) | TypeRef::Enum(id) => {
                    if let Some(idx) = user_type_index(*id, user_count) {
                        leaves.push(idx);
                    }
                }
            }
        }
        match leaves.as_slice() {
            [] => RefDep::Impossible,
            [only] => RefDep::Node(*only),
            many => {
                // Disjunction (OR) across every nominal leaf reachable through `Result`.
                let or_node = self.add_node(1);
                for &leaf in many {
                    self.add_edge(leaf, or_node);
                }
                RefDep::Node(or_node)
            }
        }
    }

    fn solve(mut self, user_count: usize) -> Vec<bool> {
        let mut head = 0;
        while let Some(&node) = self.queue.get(head) {
            head = head.saturating_add(1);
            let deps = self
                .dependents
                .get_mut(node)
                .map(core::mem::take)
                .unwrap_or_default();
            for parent in deps {
                if self.satisfied.get(parent).copied().unwrap_or(true) {
                    continue;
                }
                if let Some(rem) = self.remaining.get_mut(parent) {
                    *rem = rem.saturating_sub(1);
                    if *rem == 0 {
                        if let Some(sat) = self.satisfied.get_mut(parent) {
                            *sat = true;
                        }
                        self.queue.push(parent);
                    }
                }
            }
        }
        self.satisfied.truncate(user_count);
        self.satisfied
    }
}

/// Compute the least fixed point of finite ground inhabitation for all user types in `defs`.
fn compute_finite_inhabitation(defs: &[TypeDef]) -> Vec<bool> {
    let n = defs.len();
    let mut graph = InhabGraph::new(n);
    let mut stack: Vec<&TypeRef> = Vec::new();
    let mut leaves: Vec<usize> = Vec::new();
    let mut required: Vec<usize> = Vec::new();

    for (u, def) in defs.iter().enumerate() {
        match def {
            TypeDef::Record { fields, .. } => {
                required.clear();
                let mut impossible = false;
                for field in fields {
                    match graph.lower_type_ref(&field.ty, n, &mut stack, &mut leaves) {
                        RefDep::TriviallyFinite => {}
                        RefDep::Node(dep) => required.push(dep),
                        RefDep::Impossible => {
                            impossible = true;
                            break;
                        }
                    }
                }
                if impossible {
                    if let Some(rem) = graph.remaining.get_mut(u) {
                        *rem = usize::MAX;
                    }
                } else if required.is_empty() {
                    graph.mark_satisfied(u);
                } else {
                    if let Some(rem) = graph.remaining.get_mut(u) {
                        *rem = required.len();
                    }
                    for &dep in &required {
                        graph.add_edge(dep, u);
                    }
                }
            }
            TypeDef::Enum { variants, .. } => {
                if let Some(rem) = graph.remaining.get_mut(u) {
                    *rem = 1;
                }
                for variant in variants {
                    if graph.satisfied.get(u).copied().unwrap_or(false) {
                        break;
                    }
                    required.clear();
                    let mut impossible = false;
                    for ty in &variant.payload {
                        match graph.lower_type_ref(ty, n, &mut stack, &mut leaves) {
                            RefDep::TriviallyFinite => {}
                            RefDep::Node(dep) => required.push(dep),
                            RefDep::Impossible => {
                                impossible = true;
                                break;
                            }
                        }
                    }
                    if impossible {
                        continue;
                    }
                    match required.as_slice() {
                        [] => graph.mark_satisfied(u),
                        [only] => graph.add_edge(*only, u),
                        many => {
                            let variant_node = graph.add_node(many.len());
                            for &dep in many {
                                graph.add_edge(dep, variant_node);
                            }
                            graph.add_edge(variant_node, u);
                        }
                    }
                }
            }
        }
    }

    graph.solve(n)
}

/// Iterative depth of `ty` using `ref_depths` for user nominal leaves.
fn type_ref_depth_with(ty: &TypeRef, ref_depths: &[u32]) -> u32 {
    let mut max_depth: u32 = 0;
    let mut stack: Vec<(&TypeRef, u32)> = Vec::new();
    stack.push((ty, 0));
    while let Some((cur, prefix)) = stack.pop() {
        match cur {
            TypeRef::Unit | TypeRef::Bool | TypeRef::Int | TypeRef::Float | TypeRef::String => {
                max_depth = max_depth.max(prefix.saturating_add(1));
            }
            TypeRef::List(inner) | TypeRef::Option(inner) | TypeRef::Map(_, inner) => {
                stack.push((inner, prefix.saturating_add(1)));
            }
            TypeRef::Result(ok, err) => {
                let next = prefix.saturating_add(1);
                stack.push((err, next));
                stack.push((ok, next));
            }
            TypeRef::Record(id) | TypeRef::Enum(id) => {
                let leaf = user_type_index(*id, ref_depths.len())
                    .and_then(|idx| ref_depths.get(idx).copied())
                    .unwrap_or(1);
                max_depth = max_depth.max(prefix.saturating_add(leaf));
            }
        }
    }
    max_depth
}

fn def_decl_depth(def: Option<&TypeDef>, ref_depths: &[u32]) -> u32 {
    let Some(def) = def else {
        return 1;
    };
    let mut max_member: u32 = 0;
    for_each_member_type(def, |ty| {
        max_member = max_member.max(type_ref_depth_with(ty, ref_depths));
    });
    max_member.saturating_add(1)
}

#[cfg(test)]
mod tests {
    use alloc::boxed::Box;
    use alloc::format;
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;

    use super::*;
    use crate::types::{FieldDef, MapKeyType, VariantDef};

    fn rec(name: &str, fields: Vec<(&str, TypeRef)>) -> TypeDef {
        TypeDef::Record {
            name: String::from(name),
            fields: fields
                .into_iter()
                .map(|(n, ty)| FieldDef {
                    name: String::from(n),
                    ty,
                })
                .collect(),
        }
    }

    fn enm(name: &str, variants: Vec<(&str, Vec<TypeRef>)>) -> TypeDef {
        TypeDef::Enum {
            name: String::from(name),
            variants: variants
                .into_iter()
                .map(|(n, payload)| VariantDef {
                    name: String::from(n),
                    payload,
                })
                .collect(),
        }
    }

    fn rec_ref(idx: u16) -> TypeRef {
        TypeRef::Record(TypeId(USER_TYPE_START.saturating_add(idx)))
    }

    fn enm_ref(idx: u16) -> TypeRef {
        TypeRef::Enum(TypeId(USER_TYPE_START.saturating_add(idx)))
    }

    #[test]
    fn productive_self_cycles_are_finite_and_accepted() {
        let defs = vec![
            rec(
                "OptNode",
                vec![("next", TypeRef::Option(Box::new(rec_ref(0))))],
            ),
            rec(
                "ListNode",
                vec![("kids", TypeRef::List(Box::new(rec_ref(1))))],
            ),
            rec(
                "MapNode",
                vec![("m", TypeRef::Map(MapKeyType::String, Box::new(rec_ref(2))))],
            ),
            enm(
                "Expr",
                vec![
                    ("Lit", vec![TypeRef::Int]),
                    ("Add", vec![enm_ref(3), enm_ref(3)]),
                ],
            ),
            rec(
                "ResOk",
                vec![(
                    "r",
                    TypeRef::Result(Box::new(rec_ref(4)), Box::new(TypeRef::String)),
                )],
            ),
            rec(
                "ResErr",
                vec![(
                    "r",
                    TypeRef::Result(Box::new(TypeRef::Int), Box::new(rec_ref(5))),
                )],
            ),
        ];
        let g = TypeGraph::analyze(&defs);
        for i in 0..defs.len() {
            assert!(g.is_cyclic_index(i), "type {i} should be cyclic");
            assert!(g.is_finite_index(i), "type {i} should be finite");
            assert!(!g.is_unproductive_index(i), "type {i} should be productive");
        }
        assert_eq!(g.unproductive_indices().count(), 0);
    }

    #[test]
    fn unproductive_cycles_are_flagged() {
        let defs = vec![
            // 0: direct record self-cycle
            rec("Direct", vec![("self_ref", rec_ref(0))]),
            // 1, 2: mutual record cycle
            rec("A", vec![("b", rec_ref(2))]),
            rec("B", vec![("a", rec_ref(1))]),
            // 3: enum with only self-recursive variant
            enm("Loop", vec![("Next", vec![enm_ref(3)])]),
            // 4: Result with cycle on both sides
            rec(
                "BothSides",
                vec![(
                    "r",
                    TypeRef::Result(Box::new(rec_ref(4)), Box::new(rec_ref(4))),
                )],
            ),
            // 5: record requiring both an optional self and a mandatory self
            rec(
                "Mixed",
                vec![
                    ("opt", TypeRef::Option(Box::new(rec_ref(5)))),
                    ("req", rec_ref(5)),
                ],
            ),
        ];
        let g = TypeGraph::analyze(&defs);
        let bad: Vec<usize> = g.unproductive_indices().collect();
        assert_eq!(bad, vec![0, 1, 2, 3, 4, 5]);
        assert_eq!(g.scc_members(1), &[1, 2]);
        assert_eq!(g.scc_members(2), &[1, 2]);
    }

    #[test]
    fn empty_enum_is_allowed_acyclic_but_cannot_break_a_cycle() {
        let defs = vec![
            // 0: empty enum (acyclic, uninhabited)
            enm("Never", vec![]),
            // 1: acyclic record holding empty enum (v1.x compatible)
            rec("Wrap", vec![("n", enm_ref(0))]),
            // 2: cyclic enum whose only base variant uses Never
            enm(
                "BadEnum",
                vec![("Loop", vec![enm_ref(2)]), ("Dead", vec![enm_ref(0)])],
            ),
            // 3: cyclic record whose Result error side is Never
            rec(
                "BadRes",
                vec![(
                    "r",
                    TypeRef::Result(Box::new(rec_ref(3)), Box::new(enm_ref(0))),
                )],
            ),
        ];
        let g = TypeGraph::analyze(&defs);
        assert!(!g.is_cyclic_index(0));
        assert!(!g.is_finite_index(0));
        assert!(!g.is_unproductive_index(0));
        assert!(!g.is_cyclic_index(1));
        assert!(!g.is_finite_index(1));
        assert!(!g.is_unproductive_index(1));
        assert!(g.is_unproductive_index(2));
        assert!(g.is_unproductive_index(3));
        assert_eq!(g.unproductive_indices().collect::<Vec<_>>(), vec![2, 3]);
    }

    #[test]
    fn partial_scc_blames_only_uninhabited_member() {
        let defs = vec![
            // 0: A has a finite Leaf variant and references B
            enm("A", vec![("Leaf", vec![]), ("Node", vec![rec_ref(1)])]),
            // 1: B references A and also directly itself -> impossible
            rec("B", vec![("a", enm_ref(0)), ("self_ref", rec_ref(1))]),
        ];
        let g = TypeGraph::analyze(&defs);
        assert!(g.is_cyclic_index(0));
        assert!(g.is_cyclic_index(1));
        assert!(g.is_finite_index(0));
        assert!(!g.is_finite_index(1));
        assert_eq!(g.unproductive_indices().collect::<Vec<_>>(), vec![1]);
    }

    #[test]
    fn mutual_productive_cycles_via_enum_and_result() {
        let defs = vec![
            // 0 <-> 1 via enum base case
            enm("Stmt", vec![("Nop", vec![]), ("Block", vec![rec_ref(1)])]),
            rec("Block", vec![("first", enm_ref(0))]),
            // 2 <-> 3 via Result referencing finite type 4
            rec(
                "X",
                vec![(
                    "r",
                    TypeRef::Result(Box::new(rec_ref(3)), Box::new(rec_ref(4))),
                )],
            ),
            rec("Y", vec![("x", rec_ref(2))]),
            rec("Z", vec![("v", TypeRef::Int)]),
        ];
        let g = TypeGraph::analyze(&defs);
        assert_eq!(g.unproductive_indices().count(), 0);
        assert!(g.is_cyclic_index(0));
        assert!(g.is_cyclic_index(1));
        assert!(g.is_cyclic_index(2));
        assert!(g.is_cyclic_index(3));
        assert!(!g.is_cyclic_index(4));
    }

    #[test]
    fn deep_acyclic_chain_and_diamond_run_iteratively_without_blowup() {
        // 2,000-node acyclic diamond chain: D_i -> (D_{i+1}, D_{i+1}).
        // An exponential DFS would time out; linear SCC + DP finishes instantly.
        let count: u16 = 2_000;
        let last = count.saturating_sub(1);
        let mut defs = Vec::with_capacity(usize::from(count));
        for i in 0..count {
            let name = format!("D{i}");
            if i < last {
                let next = i.saturating_add(1);
                defs.push(rec(&name, vec![("l", rec_ref(next)), ("r", rec_ref(next))]));
            } else {
                defs.push(rec(&name, vec![("v", TypeRef::Int)]));
            }
        }
        let g = TypeGraph::analyze(&defs);
        assert_eq!(g.unproductive_indices().count(), 0);
        assert_eq!(g.decl_depth(usize::from(last)), Some(2));
        assert_eq!(g.decl_depth(0), Some(u32::from(count).saturating_add(1)));
        assert_eq!(g.acyclic_depth(0), Some(u32::from(count).saturating_add(1)));
    }

    #[test]
    fn deep_cyclic_chain_is_bounded() {
        // 2,000-node productive cycle: C_0 -> C_1 -> ... -> C_1999 -> Option<C_0>.
        let count: u16 = 2_000;
        let last = count.saturating_sub(1);
        let mut defs = Vec::with_capacity(usize::from(count));
        for i in 0..count {
            let name = format!("C{i}");
            if i < last {
                defs.push(rec(&name, vec![("next", rec_ref(i.saturating_add(1)))]));
            } else {
                defs.push(rec(
                    &name,
                    vec![("head", TypeRef::Option(Box::new(rec_ref(0))))],
                ));
            }
        }
        let g = TypeGraph::analyze(&defs);
        assert_eq!(g.unproductive_indices().count(), 0);
        for i in 0..usize::from(count) {
            assert!(g.is_cyclic_index(i));
            assert!(g.is_finite_index(i));
            assert_eq!(g.ref_depth(i), Some(1));
            assert_eq!(g.acyclic_depth(i), None);
        }
        assert_eq!(g.decl_depth(0), Some(2));
        assert_eq!(g.decl_depth(usize::from(last)), Some(3));
    }
}
