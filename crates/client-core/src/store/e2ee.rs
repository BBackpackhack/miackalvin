//! E2EE state in the store: the manager's UI-facing [`E2eeView`] (slice
//! [`Slices::E2EE`]) and helpers the manager needs to decide group
//! membership.

use super::{Changes, Slices, Store};
use crate::e2ee::E2eeView;
use miackalvin_proto::models::Member;
use miackalvin_proto::permissions::{PermissionContext, RolePerms, compute_channel_permissions};
use miackalvin_proto::*;

impl Store {
    /// What the E2EE manager reports (status, devices, trust, notices).
    pub fn e2ee(&self) -> &E2eeView {
        &self.e2ee
    }

    pub fn set_e2ee_view(&mut self, view: E2eeView) -> Changes {
        let mut ch = Changes::default();
        if self.e2ee != view {
            self.e2ee = view;
            ch.add(Slices::E2EE);
        }
        self.commit(&ch);
        ch
    }

    /// The session's E2EE device changed (registered after READY).
    pub fn set_device_id(&mut self, device: Option<DeviceId>) -> Changes {
        let mut ch = Changes::default();
        if self.device_id != device {
            self.device_id = device;
            ch.add(Slices::ME);
        }
        self.commit(&ch);
        ch
    }

    /// Whether a guild member can see `channel` (E2EE group membership for
    /// guild channels). Threads use their parent's overwrites.
    pub fn member_can_view(&self, channel: ChannelId, member: &Member) -> bool {
        let Some(c) = self.channels.get(&channel) else {
            return false;
        };
        let Some(gid) = c.guild_id else {
            return c.recipients.iter().any(|u| u.id == member.user.id);
        };
        let Some(g) = self.guilds.get(&gid) else {
            return false;
        };
        let overwrites = if c.kind.is_thread() {
            c.parent_id
                .and_then(|p| self.channels.get(&p))
                .map(|p| p.overwrites.as_slice())
                .unwrap_or(&[])
        } else {
            c.overwrites.as_slice()
        };
        let roles: Vec<RolePerms> = g
            .roles
            .iter()
            .map(|r| RolePerms {
                id: r.id,
                position: r.position,
                permissions: r.permissions,
            })
            .collect();
        let ctx = PermissionContext {
            guild_id: gid,
            owner_id: g.guild.owner_id,
            user_id: member.user.id,
            guild_roles: &roles,
            member_roles: &member.roles,
            timed_out: member.is_timed_out(crate::platform::now()),
        };
        compute_channel_permissions(&ctx, overwrites).contains(Permissions::VIEW_CHANNEL)
    }
}
