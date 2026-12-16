//! User and group names of the host, from `/etc/passwd` and `/etc/group` (NixOS declares its
//! system users there): the credentials socket names its peer by user name, and the sockets go
//! to their groups by name.

use std::path::Path;

/// The name of the user with `uid` in the passwd file at `path`.
pub fn user_name(path: &Path, uid: u32) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let id: u32 = fields.nth(1)?.parse().ok()?;
        (id == uid).then(|| name.to_owned())
    })
}

/// The id of the group `name` in the group file at `path`.
pub fn group_id(path: &Path, name: &str) -> Option<u32> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().find_map(|line| {
        let mut fields = line.split(':');
        (fields.next()? == name).then_some(())?;
        fields.nth(1)?.parse().ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_ids() {
        let t = tempfile::tempdir().unwrap();
        let passwd = t.path().join("passwd");
        std::fs::write(
            &passwd,
            "root:x:0:0::/root:/bin/sh\ncr-egress-alpha:x:991:990::/var/empty:/bin/false\n",
        )
        .unwrap();
        assert_eq!(user_name(&passwd, 991).as_deref(), Some("cr-egress-alpha"));
        assert_eq!(user_name(&passwd, 5), None);
        let group = t.path().join("group");
        std::fs::write(
            &group,
            "root:x:0:\ncontrolroom-credentials:x:989:cr-egress-alpha\n",
        )
        .unwrap();
        assert_eq!(group_id(&group, "controlroom-credentials"), Some(989));
        assert_eq!(group_id(&group, "nobody"), None);
    }
}
