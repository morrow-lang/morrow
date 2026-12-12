// The editor plugin shared by the homepage and the playground.
export const EDITOR_SOURCE = `pub fn complete(prefix: String) -> List<String> {
    ["map", "match", "max", "print"]
        .filter(|word| word.starts_with(prefix))
}
`;
