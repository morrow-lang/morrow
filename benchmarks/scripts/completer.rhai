fn complete(current, default_branch) {
    let rows = [];
    for branch in git_branches() {
        if branch == default_branch {
            rows.push(#{ name: branch, weight: 1000 });
        } else if branch.starts_with(current) {
            rows.push(#{ name: branch, weight: 100 - branch.bytes });
        }
    }
    rows.sort(|a, b| {
        if a.weight != b.weight { b.weight - a.weight }
        else if a.name < b.name { -1 }
        else if a.name > b.name { 1 }
        else { 0 }
    });
    rows.extract(0, 12).map(|row| row.name)
}
