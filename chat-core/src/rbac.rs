//! Pure permission policy shared by the server and clients.
use uuid::Uuid;

pub type Permissions = i64;
pub const MANAGE_COMMUNITY: Permissions = 1 << 0;
pub const MANAGE_ROLES: Permissions = 1 << 1;
pub const MANAGE_CHANNELS: Permissions = 1 << 2;
pub const CREATE_INVITE: Permissions = 1 << 3;
pub const APPROVE_MEMBERS: Permissions = 1 << 4;
pub const REMOVE_MEMBERS: Permissions = 1 << 5;
pub const MODERATE_MESSAGES: Permissions = 1 << 6;
pub const VIEW_CHANNEL: Permissions = 1 << 7;
pub const SEND_MESSAGES: Permissions = 1 << 8;
pub const OWNER: Permissions = 511;
pub const MOD: Permissions = OWNER & !(MANAGE_COMMUNITY | MANAGE_ROLES);
pub const USER: Permissions = CREATE_INVITE | VIEW_CHANNEL | SEND_MESSAGES;
pub const CHANNEL_BITS: Permissions =
    MANAGE_CHANNELS | MODERATE_MESSAGES | VIEW_CHANNEL | SEND_MESSAGES;

const PERMISSION_NAMES: [(Permissions, &str); 9] = [
    (APPROVE_MEMBERS, "approve_members"),
    (CREATE_INVITE, "create_invite"),
    (MANAGE_CHANNELS, "manage_channels"),
    (MANAGE_COMMUNITY, "manage_community"),
    (MANAGE_ROLES, "manage_roles"),
    (MODERATE_MESSAGES, "moderate_messages"),
    (REMOVE_MEMBERS, "remove_members"),
    (SEND_MESSAGES, "send_messages"),
    (VIEW_CHANNEL, "view_channel"),
];

pub fn names(mask: Permissions) -> Vec<&'static str> {
    PERMISSION_NAMES
        .into_iter()
        .filter_map(|(bit, name)| (mask & bit != 0).then_some(name))
        .collect()
}

pub fn parse_permission_names(permission_names: &[String]) -> Option<Permissions> {
    let mut mask = 0;
    for name in permission_names {
        let (bit, _) = PERMISSION_NAMES
            .iter()
            .find(|(_, canonical)| name == canonical)?;
        if mask & bit != 0 {
            return None;
        }
        mask |= bit;
    }
    Some(mask)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SystemKind {
    Owner,
    Mod,
    User,
}
#[derive(Clone, Copy)]
pub struct Role {
    pub id: Uuid,
    pub community: Uuid,
    pub kind: SystemKind,
    pub permissions: Permissions,
    pub active: bool,
}
#[derive(Clone, Copy)]
pub struct Member {
    pub account: Uuid,
    pub community: Uuid,
    pub active: bool,
}
pub struct Community {
    pub id: Uuid,
    pub owner: Uuid,
    pub active: bool,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Category(Uuid),
    Channel(Uuid),
}
pub struct Grant {
    pub community: Uuid,
    pub role: Uuid,
    pub scope: Scope,
    pub permissions: Permissions,
    pub active: bool,
}
pub struct Category {
    pub id: Uuid,
    pub community: Uuid,
    pub scoped: bool,
    pub active: bool,
}
pub struct Channel {
    pub id: Uuid,
    pub community: Uuid,
    pub category: Option<Uuid>,
    pub category_scoped: bool,
    pub scoped: bool,
    pub active: bool,
}
impl Community {
    fn eligible(&self, m: Member) -> bool {
        self.active && m.active && m.community == self.id
    }
    fn owner(&self, m: Member) -> bool {
        self.eligible(m) && m.account == self.owner
    }
    fn role_eligible(&self, r: &Role) -> bool {
        r.active && r.community == self.id && r.kind != SystemKind::Owner
    }
    pub fn permissions(&self, m: Member, roles: &[Role]) -> Permissions {
        if !self.eligible(m) {
            return 0;
        }
        if self.owner(m) {
            return OWNER;
        }
        roles
            .iter()
            .filter(|r| self.role_eligible(r))
            .fold(0, |mask, r| mask | (r.permissions & OWNER))
    }
    pub fn category_permissions(
        &self,
        m: Member,
        roles: &[Role],
        category: &Category,
        grants: &[Grant],
    ) -> Permissions {
        if !self.eligible(m) || !category.active || category.community != self.id {
            return 0;
        }
        if self.owner(m) {
            return OWNER;
        }
        let inherited = if category.scoped {
            0
        } else {
            self.permissions(m, roles) & CHANNEL_BITS
        };
        self.scoped_permissions(roles, grants, inherited, |scope| {
            scope == Scope::Category(category.id)
        })
    }

    pub fn channel_permissions(
        &self,
        m: Member,
        roles: &[Role],
        channel: &Channel,
        grants: &[Grant],
    ) -> Permissions {
        if !self.eligible(m) || !channel.active || channel.community != self.id {
            return 0;
        }
        if self.owner(m) {
            return OWNER;
        }
        let inherited = if channel.scoped || channel.category_scoped {
            0
        } else {
            self.permissions(m, roles) & CHANNEL_BITS
        };
        self.scoped_permissions(roles, grants, inherited, |scope| match scope {
            Scope::Channel(id) => id == channel.id,
            Scope::Category(id) => Some(id) == channel.category,
        })
    }

    fn scoped_permissions(
        &self,
        roles: &[Role],
        grants: &[Grant],
        inherited: Permissions,
        matches_scope: impl Fn(Scope) -> bool,
    ) -> Permissions {
        grants
            .iter()
            .filter(|g| {
                g.active
                    && g.community == self.id
                    && roles
                        .iter()
                        .any(|r| r.id == g.role && self.role_eligible(r))
                    && matches_scope(g.scope)
            })
            .fold(inherited, |mask, g| mask | (g.permissions & CHANNEL_BITS))
    }
    pub fn can_set_role_scope(
        &self,
        actor: Member,
        _actor_roles: &[Role],
        target_role: &Role,
        scope_authority: Permissions,
        old_mask: Permissions,
        new_mask: Permissions,
    ) -> bool {
        self.eligible(actor)
            && self.role_eligible(target_role)
            && new_mask & !CHANNEL_BITS == 0
            && scope_authority & MANAGE_CHANNELS != 0
            && (old_mask ^ new_mask) & !scope_authority == 0
    }

    pub fn can_change_roles(
        &self,
        actor: Member,
        actor_roles: &[Role],
        target: Member,
        old: &[Role],
        new: &[Role],
    ) -> bool {
        let authority = self.permissions(actor, actor_roles);
        self.eligible(target)
            && !self.owner(target)
            && authority & MANAGE_ROLES != 0
            && new
                .iter()
                .any(|r| r.kind == SystemKind::User && self.role_eligible(r))
            && old.iter().chain(new).all(|r| self.role_eligible(r))
            && old
                .iter()
                .filter(|r| !new.iter().any(|n| n.id == r.id))
                .chain(new.iter().filter(|r| !old.iter().any(|n| n.id == r.id)))
                .all(|r| r.permissions & !authority == 0)
    }
    pub fn can_remove(
        &self,
        actor: Member,
        actor_roles: &[Role],
        target: Member,
        target_roles: &[Role],
    ) -> bool {
        self.eligible(target)
            && actor.account != target.account
            && !self.owner(target)
            && self.permissions(actor, actor_roles) & REMOVE_MEMBERS != 0
            && (self.owner(actor)
                || self.permissions(target, target_roles) & (REMOVE_MEMBERS | MANAGE_ROLES) == 0)
    }
    pub fn can_leave(&self, m: Member) -> bool {
        self.eligible(m) && !self.owner(m)
    }
    pub fn can_transfer(&self, actor: Member, target: Member) -> bool {
        self.owner(actor) && self.eligible(target) && actor.account != target.account
    }
}
pub fn can_send(mask: Permissions) -> bool {
    mask & (VIEW_CHANNEL | SEND_MESSAGES) == VIEW_CHANNEL | SEND_MESSAGES
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_masks_and_names() {
        assert_eq!(OWNER, 511);
        assert_eq!(MOD, 508);
        assert_eq!(USER, 392);
        assert_eq!(
            names(OWNER),
            [
                "approve_members",
                "create_invite",
                "manage_channels",
                "manage_community",
                "manage_roles",
                "moderate_messages",
                "remove_members",
                "send_messages",
                "view_channel"
            ]
        );
        assert_eq!(
            names(USER),
            ["create_invite", "send_messages", "view_channel"]
        );
    }
    #[test]
    fn scoped_policy_and_member_actions() {
        let id = Uuid::now_v7();
        let owner_id = Uuid::now_v7();
        let community = Community {
            id,
            owner: owner_id,
            active: true,
        };
        let owner = Member {
            account: owner_id,
            community: id,
            active: true,
        };
        let user = Member {
            account: Uuid::now_v7(),
            ..owner
        };
        let moderator = Member {
            account: Uuid::now_v7(),
            ..owner
        };
        let inactive = Member {
            active: false,
            ..user
        };
        let foreign = Member {
            community: Uuid::now_v7(),
            ..user
        };
        let user_role = Role {
            id: Uuid::now_v7(),
            community: id,
            kind: SystemKind::User,
            permissions: USER,
            active: true,
        };
        let mod_role = Role {
            id: Uuid::now_v7(),
            kind: SystemKind::Mod,
            permissions: MOD,
            ..user_role
        };
        let owner_role = Role {
            id: Uuid::now_v7(),
            kind: SystemKind::Owner,
            permissions: OWNER,
            ..user_role
        };
        let user_roles = [user_role];
        let mod_roles = [user_role, mod_role];
        for (member, roles, expected) in [
            (owner, &[][..], OWNER),
            (moderator, &mod_roles[..], MOD),
            (user, &user_roles[..], USER),
            (user, &[][..], 0),
            (inactive, &mod_roles[..], 0),
            (foreign, &mod_roles[..], 0),
            (user, &[owner_role][..], 0),
        ] {
            assert_eq!(community.permissions(member, roles), expected);
        }
        let category = Uuid::now_v7();
        let mut channel = Channel {
            id: Uuid::now_v7(),
            community: id,
            category: Some(category),
            category_scoped: false,
            scoped: false,
            active: true,
        };
        assert!(can_send(community.channel_permissions(
            user,
            &user_roles,
            &channel,
            &[]
        )));
        channel.scoped = true;
        let grants = [
            Grant {
                community: id,
                role: mod_role.id,
                scope: Scope::Category(category),
                permissions: VIEW_CHANNEL,
                active: true,
            },
            Grant {
                community: id,
                role: mod_role.id,
                scope: Scope::Channel(channel.id),
                permissions: SEND_MESSAGES | MANAGE_COMMUNITY,
                active: true,
            },
            Grant {
                community: Uuid::now_v7(),
                role: user_role.id,
                scope: Scope::Channel(channel.id),
                permissions: OWNER,
                active: true,
            },
        ];
        assert_eq!(
            community.channel_permissions(user, &user_roles, &channel, &grants),
            0
        );
        assert_eq!(
            community.channel_permissions(moderator, &mod_roles, &channel, &grants),
            VIEW_CHANNEL | SEND_MESSAGES
        );
        assert_eq!(
            community.channel_permissions(owner, &[], &channel, &grants),
            OWNER
        );
        assert!(!can_send(community.channel_permissions(
            moderator,
            &mod_roles,
            &channel,
            &grants[..1]
        )));
        assert!(!can_send(community.channel_permissions(
            moderator,
            &mod_roles,
            &channel,
            &grants[1..]
        )));
        channel.active = false;
        assert_eq!(
            community.channel_permissions(owner, &[], &channel, &grants),
            0
        );
        assert!(community.can_change_roles(owner, &[], user, &user_roles, &mod_roles));
        assert!(!community.can_change_roles(moderator, &mod_roles, user, &user_roles, &mod_roles));
        assert!(!community.can_change_roles(owner, &[], user, &user_roles, &[owner_role]));
        assert!(!community.can_change_roles(owner, &[], user, &user_roles, &[]));
        let limited = Role {
            permissions: MANAGE_ROLES | USER,
            ..mod_role
        };
        assert!(!community.can_change_roles(moderator, &[limited], user, &user_roles, &mod_roles));
        assert!(!community.can_change_roles(moderator, &[limited], user, &mod_roles, &user_roles));
        assert!(community.can_remove(moderator, &mod_roles, user, &user_roles));
        assert!(!community.can_remove(moderator, &mod_roles, owner, &[]));
        assert!(!community.can_remove(moderator, &mod_roles, moderator, &mod_roles));
        assert!(!community.can_remove(moderator, &mod_roles, user, &mod_roles));
        assert!(community.can_remove(owner, &[], moderator, &mod_roles));
        assert!(!community.can_leave(owner));
        assert!(community.can_leave(user));
        assert!(!community.can_leave(inactive));
        assert!(community.can_transfer(owner, user));
        assert!(!community.can_transfer(owner, owner));
        assert!(!community.can_transfer(owner, inactive));
        assert!(!community.can_transfer(user, moderator));
        assert!(!community.can_transfer(owner, foreign));
    }
}

#[cfg(test)]
#[test]
fn category_and_channel_inheritance_and_scope_authority() {
    let community = Community {
        id: Uuid::from_u128(1),
        owner: Uuid::from_u128(2),
        active: true,
    };
    let owner = Member {
        community: community.id,
        account: community.owner,
        active: true,
    };
    let moderator = Member {
        account: Uuid::from_u128(3),
        ..owner
    };
    let role = Role {
        id: Uuid::from_u128(4),
        community: community.id,
        kind: SystemKind::Mod,
        permissions: MOD,
        active: true,
    };
    let roles = [role];
    let mut category = Category {
        id: Uuid::from_u128(5),
        community: community.id,
        scoped: false,
        active: true,
    };
    let mut channel = Channel {
        id: Uuid::from_u128(6),
        community: community.id,
        category: Some(category.id),
        category_scoped: false,
        scoped: false,
        active: true,
    };
    let grants = [
        Grant {
            community: community.id,
            role: role.id,
            scope: Scope::Category(category.id),
            permissions: VIEW_CHANNEL | MANAGE_ROLES,
            active: true,
        },
        Grant {
            community: community.id,
            role: role.id,
            scope: Scope::Channel(channel.id),
            permissions: SEND_MESSAGES,
            active: true,
        },
        Grant {
            community: community.id,
            role: role.id,
            scope: Scope::Channel(channel.id),
            permissions: MANAGE_CHANNELS,
            active: false,
        },
    ];
    for category_scoped in [false, true] {
        category.scoped = category_scoped;
        channel.category_scoped = category_scoped;
        assert_eq!(
            community.category_permissions(moderator, &roles, &category, &grants),
            if category_scoped {
                VIEW_CHANNEL
            } else {
                CHANNEL_BITS
            }
        );
        assert_eq!(
            community.category_permissions(owner, &[], &category, &[]),
            OWNER
        );
        for channel_scoped in [false, true] {
            channel.scoped = channel_scoped;
            assert_eq!(
                community.channel_permissions(moderator, &roles, &channel, &grants),
                if category_scoped || channel_scoped {
                    VIEW_CHANNEL | SEND_MESSAGES
                } else {
                    CHANNEL_BITS
                }
            );
            assert_eq!(
                community.channel_permissions(owner, &[], &channel, &[]),
                OWNER
            );
        }
    }
    category.active = false;
    assert_eq!(
        community.category_permissions(owner, &[], &category, &grants),
        0
    );
    category.active = true;
    category.community = Uuid::nil();
    assert_eq!(
        community.category_permissions(moderator, &roles, &category, &grants),
        0
    );
    category.community = community.id;
    let inactive = Member {
        active: false,
        ..moderator
    };
    assert_eq!(
        community.category_permissions(inactive, &roles, &category, &grants),
        0
    );

    let authority = MANAGE_CHANNELS | VIEW_CHANNEL;
    assert!(community.can_set_role_scope(moderator, &roles, &role, authority, 0, VIEW_CHANNEL));
    assert!(community.can_set_role_scope(moderator, &roles, &role, authority, authority, 0));
    assert!(!community.can_set_role_scope(moderator, &roles, &role, authority, 0, SEND_MESSAGES));
    assert!(!community.can_set_role_scope(moderator, &roles, &role, authority, SEND_MESSAGES, 0));
    assert!(!community.can_set_role_scope(moderator, &roles, &role, VIEW_CHANNEL, 0, VIEW_CHANNEL));
    assert!(!community.can_set_role_scope(inactive, &roles, &role, OWNER, 0, VIEW_CHANNEL));
    assert!(community.can_set_role_scope(owner, &[], &role, OWNER, 0, CHANNEL_BITS));
    assert!(!community.can_set_role_scope(owner, &[], &role, OWNER, 0, MANAGE_ROLES));
    for target in [
        Role {
            kind: SystemKind::Owner,
            ..role
        },
        Role {
            active: false,
            ..role
        },
        Role {
            community: Uuid::nil(),
            ..role
        },
    ] {
        assert!(!community.can_set_role_scope(owner, &[], &target, OWNER, 0, VIEW_CHANNEL));
    }

    assert_eq!(
        parse_permission_names(
            &names(OWNER)
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        ),
        Some(OWNER)
    );
    assert_eq!(parse_permission_names(&[]), Some(0));
    assert_eq!(parse_permission_names(&["unknown".into()]), None);
    assert_eq!(
        parse_permission_names(&["view_channel".into(), "view_channel".into()]),
        None
    );
}
