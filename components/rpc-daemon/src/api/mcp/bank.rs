//! The banker's direct reply identifies the service. Preserve any terms as displayed.

use super::{
    ApiError, ApiState, CommandStatus,
    catalog::{Merchant, conflict, invalid, ready},
    dialog::{self, DialogResponse, ObjectTarget},
};
use crate::{dialog::merchant::Service, state::ObservationMetadata};
use darpc_model::{ClientSnapshot, DialogInput, DialogInteraction, DialogState};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU32;

#[derive(Serialize)]
pub(super) struct BankPrompt {
    observation: ObservationMetadata,
    revision: u32,
    npc_id: u32,
    npc: Option<String>,
    service: Service,
    gold: u32,
    content: Option<String>,
    prolog: Option<String>,
    maximum_bytes: u8,
    epilog: Option<String>,
}

fn prompt<'a>(
    menu: &Merchant,
    page: &'a DialogState,
) -> Result<(Service, &'a DialogInput), ApiError> {
    if let Some(service @ (Service::DepositMoney | Service::WithdrawMoney)) =
        menu.context.as_ref().map(|context| context.service)
        && let DialogInteraction::Input(input) = &page.interaction
    {
        return Ok((service, input));
    }
    Err(conflict(
        menu.identity.pid,
        "wrong_merchant_page",
        "Open Deposit Money or Withdraw Money and wait for the amount prompt",
    ))
}

fn carried_gold(pid: u32, snapshot: &ClientSnapshot) -> Result<u32, ApiError> {
    snapshot.character.as_ref().map(|c| c.gold).ok_or_else(|| {
        conflict(
            pid,
            "client_state_unavailable",
            "Carried gold is unavailable",
        )
    })
}

pub(super) fn read(state: &ApiState, client: &str) -> Result<BankPrompt, ApiError> {
    let menu = Merchant::resolve(state, client)?;
    let pid = menu.identity.pid;
    let page = ready(pid, &menu.snapshot)?;
    let (service, input) = prompt(&menu, page)?;
    Ok(BankPrompt {
        observation: ObservationMetadata::from_model(pid, &menu.snapshot),
        revision: page.revision,
        npc_id: page.target.id,
        npc: page.speaker.name.clone(),
        service,
        gold: carried_gold(pid, &menu.snapshot)?,
        content: page.content.clone(),
        prolog: input.prolog.clone(),
        maximum_bytes: input.maximum_bytes,
        epilog: input.epilog.clone(),
    })
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct BankGold {
    client: String,
    /// Current amount prompt revision from get_bank_prompt.
    revision: NonZeroU32,
    /// Exact amount in gold. Only decimal digits are sent to the banker.
    amount: NonZeroU32,
    /// Optionally require this NPC object ID or exact name, ignoring ASCII case.
    npc: Option<ObjectTarget>,
}

pub(super) async fn transfer(
    state: &ApiState,
    args: BankGold,
    direction: Service,
) -> Result<CommandStatus, ApiError> {
    let menu = Merchant::resolve(state, &args.client)?;
    let pid = menu.identity.pid;
    let page = menu.page(args.revision)?;
    let (service, prompt) = prompt(&menu, page)?;
    if service != direction {
        return Err(conflict(
            pid,
            "wrong_merchant_page",
            "The bank prompt is for the opposite transfer",
        ));
    }
    menu.check_npc(page, args.npc.as_ref())?;
    let input = args.amount.to_string();
    if input.len() > usize::from(prompt.maximum_bytes) {
        return Err(invalid(pid, "Amount exceeds the bank prompt's input limit"));
    }
    let check_balance = |snapshot: &ClientSnapshot| {
        let gold = carried_gold(pid, snapshot)?;
        match service {
            Service::DepositMoney if args.amount.get() > gold => Err(conflict(
                pid,
                "insufficient_gold",
                "The deposit exceeds carried gold",
            )),
            Service::WithdrawMoney if gold.checked_add(args.amount.get()).is_none() => {
                Err(conflict(
                    pid,
                    "gold_overflow",
                    "The withdrawal would overflow carried gold",
                ))
            }
            _ => Ok(()),
        }
    };
    check_balance(&menu.snapshot)?;
    let fresh = dialog::refresh_reviewed(state, menu.identity, &menu.snapshot).await?;
    check_balance(&fresh)?;
    dialog::respond_on(
        state,
        menu.identity,
        &fresh,
        page.revision,
        DialogResponse::Input { input },
    )
    .await
}
