//! The projects of a computer, told with the folder that several of them share said once.

use icebow_proto::Project;

use super::SEPARATORS;

/// The top folder of a path, with its drive on Windows. Projects are put together only within one, as
/// those further apart share no folder worth naming.
fn top_of(path: &str) -> &str {
    let folders = path.trim_start_matches(SEPARATORS);
    let mut ends = folders.match_indices(SEPARATORS).map(|(at, _)| at);
    let first = ends.next().unwrap_or(folders.len());
    if folders[..first].ends_with(':') { &folders[..ends.next().unwrap_or(folders.len())] } else { &folders[..first] }
}

/// How much of every path is the folder they all lie in, its closing separator included.
fn shared_folder(paths: &[&str]) -> usize {
    let Some((first, others)) = paths.split_first() else { return 0 };
    let alike = others.iter().fold(first.len(), |alike, path| {
        first[..alike]
            .char_indices()
            .zip(path.chars())
            .find(|((_, a), b)| a != b)
            .map_or_else(|| alike.min(path.len()), |((at, _), _)| at)
    });
    first[..alike].rfind(SEPARATORS).map_or(0, |at| at + 1)
}

/// A project by its path, after its name when the path does not end in it.
fn named(project: &Project, path: &str) -> String {
    let name = project.name.trim();
    let folder = path.rsplit(SEPARATORS).next().unwrap_or_default();
    if path.is_empty() {
        name.to_owned()
    } else if name.is_empty() || folder.eq_ignore_ascii_case(name) {
        path.to_owned()
    } else {
        format!("{name}: {path}")
    }
}

/// A line for each folder that holds several projects, then one for the rest by their whole paths.
pub(super) fn lines(projects: &[Project]) -> Vec<String> {
    let mut tops: Vec<(&str, Vec<(&Project, &str)>)> = Vec::new();
    for project in projects {
        let path = project.path.trim().trim_end_matches(SEPARATORS);
        let top = top_of(path);
        match tops.iter_mut().find(|(known, _)| *known == top) {
            Some((_, together)) => together.push((project, path)),
            None => tops.push((top, vec![(project, path)])),
        }
    }
    let (mut told, mut apart) = (Vec::new(), Vec::new());
    for (_, together) in tops {
        let paths: Vec<&str> = together.iter().map(|(_, path)| *path).collect();
        let shared = if paths.len() > 1 { shared_folder(&paths) } else { 0 };
        let folder = paths[0][..shared].trim_end_matches(SEPARATORS);
        if folder.is_empty() || folder.ends_with(':') {
            apart.extend(together.iter().map(|(project, path)| named(project, path)));
            continue;
        }
        let inside: Vec<String> = together.iter().map(|(project, path)| named(project, &path[shared..])).collect();
        told.push(format!("  Projects in {folder}: {}", inside.join(", ")));
    }
    if !apart.is_empty() {
        told.push(format!("  Projects: {}", apart.join(", ")));
    }
    told
}

#[cfg(test)]
mod tests {
    use icebow_proto::ProjectId;

    use super::*;

    fn told(projects: &[(&str, &str)]) -> Vec<String> {
        let projects: Vec<Project> = projects
            .iter()
            .map(|(name, path)| Project {
                id: ProjectId((*path).into()),
                name: (*name).into(),
                path: (*path).into(),
                repository: true,
                branch: None,
                github: false,
                github_repo: None,
                forge: None,
                forge_host: None,
                forge_repo: None,
                added_ms: 0,
                logo: None,
                managed: false,
            })
            .collect();
        lines(&projects)
    }

    #[test]
    fn projects_in_one_folder_name_it_once_and_keep_what_lies_below_it() {
        let mac = told(&[
            ("Icebow", "/Users/sam/Code/rust/Icebow"),
            ("aSnap", "/Users/sam/Code/Otter/aSnap/"),
            ("Site", "/Users/sam/Code/web"),
        ]);
        assert_eq!(mac, ["  Projects in /Users/sam/Code: rust/Icebow, Otter/aSnap, Site: web"]);
    }

    #[test]
    fn a_project_on_another_drive_keeps_its_whole_path() {
        let pc = told(&[
            ("Icebow", r"E:\projects\Icebow"),
            ("voice", r"C:\Users\Sam\.icebow\repos\voice-a25"),
            ("115Go", r"E:\projects\115Go"),
        ]);
        assert_eq!(
            pc,
            [r"  Projects in E:\projects: Icebow, 115Go", r"  Projects: voice: C:\Users\Sam\.icebow\repos\voice-a25"]
        );
        // The same drive is not yet the same folder.
        let one_drive = told(&[
            ("Icebow", r"C:\projects\Icebow"),
            ("aSnap", r"C:\projects\aSnap"),
            ("voice-a25", r"C:\Users\Sam\.icebow\repos\voice-a25"),
        ]);
        assert_eq!(
            one_drive,
            [r"  Projects in C:\projects: Icebow, aSnap", r"  Projects: C:\Users\Sam\.icebow\repos\voice-a25"]
        );
        assert_eq!(told(&[("a", r"E:\a"), ("b", r"E:\a\b")]), [r"  Projects: E:\a, E:\a\b"]);
    }

    #[test]
    fn projects_that_share_no_folder_are_told_whole() {
        assert_eq!(told(&[("app", "/srv/app"), ("web", "/home/web")]), ["  Projects: /srv/app, /home/web"]);
        assert_eq!(told(&[("code", "/code"), ("web", "/code/web")]), ["  Projects: /code, /code/web"]);
        // Names that only begin alike are not one folder, and a letter of several bytes is not cut.
        assert_eq!(
            told(&[("a", "/c/r\u{e9}1/a"), ("b", "/c/r\u{e8}1/b")]),
            ["  Projects in /c: r\u{e9}1/a, r\u{e8}1/b"]
        );
        assert_eq!(told(&[("Notes", "")]), ["  Projects: Notes"]);
        assert!(told(&[]).is_empty());
    }
}
