//! Match a retained prompt or named member first, then follow ordered group updates.

use super::{Condition, GroupMember, Outcome};
use darpc_model::{GroupInvitation, GroupState, GroupUpdate};

fn matches_name(filter: Option<&str>, name: &str) -> bool {
    filter.is_none_or(|wanted| wanted.eq_ignore_ascii_case(name))
}

pub(super) fn setting(open: bool, group: &GroupState) -> Option<Outcome> {
    (group.is_group_open == Some(open)).then_some(Outcome::GroupOpen {
        is_group_open: open,
    })
}

fn received(invitation: &GroupInvitation) -> Outcome {
    Outcome::GroupInvitationReceived {
        invitation_id: invitation.id,
        inviter: invitation.inviter.clone(),
    }
}

fn joined(member: &darpc_model::GroupMember) -> Outcome {
    Outcome::GroupMemberJoined {
        member: GroupMember::from(member),
    }
}

pub(super) fn initial(condition: &Condition, group: &GroupState) -> Option<Outcome> {
    match condition {
        Condition::GroupInvitationReceived { inviter } => group
            .invitations
            .iter()
            .find(|i| matches_name(inviter.as_deref(), &i.inviter))
            .map(received),
        Condition::GroupMemberJoined { name: Some(name) } => group
            .members
            .iter()
            .find(|m| name.eq_ignore_ascii_case(&m.name))
            .map(joined),
        _ => None,
    }
}

pub(super) fn event(
    condition: &Condition,
    update: GroupUpdate,
    character_name: Option<&str>,
) -> Option<Outcome> {
    match (condition, update) {
        (Condition::GroupOpen { open }, update) => setting(*open, update.state()?),
        (
            Condition::GroupInvitationReceived { inviter },
            GroupUpdate::InvitationReceived { invitation, .. },
        ) if matches_name(inviter.as_deref(), &invitation.inviter) => Some(received(&invitation)),
        // The first nonempty roster arrives as one Joined event with no MemberJoined events.
        (Condition::GroupMemberJoined { name }, GroupUpdate::Joined { state }) => {
            let member = match name {
                Some(name) => state
                    .members
                    .iter()
                    .find(|m| name.eq_ignore_ascii_case(&m.name)),
                None => state
                    .members
                    .iter()
                    .find(|m| character_name.is_none_or(|me| !me.eq_ignore_ascii_case(&m.name)))
                    .or_else(|| state.members.first()),
            };
            member.map(joined)
        }
        (Condition::GroupMemberJoined { name }, GroupUpdate::MemberJoined { member, .. })
            if matches_name(name.as_deref(), &member.name) =>
        {
            Some(joined(&member))
        }
        (Condition::GroupMemberLeft { name }, GroupUpdate::MemberLeft { member, .. })
            if matches_name(name.as_deref(), &member.name) =>
        {
            Some(Outcome::GroupMemberLeft {
                member: GroupMember::from(&member),
            })
        }
        (Condition::GroupDisbanded {}, GroupUpdate::Disbanded { .. }) => {
            Some(Outcome::GroupDisbanded)
        }
        _ => None,
    }
}
