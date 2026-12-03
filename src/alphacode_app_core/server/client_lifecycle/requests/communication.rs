//! Communication request handlers.
use super::*;

pub(super) async fn dispatch(
    request: Request,
    ctx: &mut DispatchContext<'_>,
) -> Result<DispatchOutcome> {
    match request {
        Request::CommShare {
            id,
            session_id: req_session_id,
            key,
            value,
            append,
        } => {
            handle_comm_share(
                id,
                req_session_id,
                key,
                value,
                append,
                ctx.client_event_tx,
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.shared_context,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
            )
            .await;
        }

        Request::CommRead {
            id,
            session_id: req_session_id,
            key,
        } => {
            handle_comm_read(
                id,
                req_session_id,
                key,
                ctx.client_event_tx,
                ctx.swarm_members,
                ctx.shared_context,
            )
            .await;
        }

        Request::CommMessage {
            id,
            from_session,
            message,
            to_session,
            channel,
            delivery,
            wake,
            tldr,
        } => {
            handle_comm_message(
                id,
                from_session,
                message,
                to_session,
                channel,
                delivery,
                wake,
                tldr,
                ctx.client_event_tx,
                ctx.sessions,
                ctx.soft_interrupt_queues,
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.channel_subscriptions,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
                ctx.client_connections,
            )
            .await;
        }

        Request::CommList {
            id,
            session_id: req_session_id,
        } => {
            handle_comm_list(
                id,
                req_session_id,
                ctx.client_event_tx,
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.file_touch,
                ctx.sessions,
                ctx.client_connections,
            )
            .await;
        }

        Request::CommListChannels {
            id,
            session_id: req_session_id,
        } => {
            handle_comm_list_channels(
                id,
                req_session_id,
                ctx.client_event_tx,
                ctx.swarm_members,
                ctx.channel_subscriptions,
            )
            .await;
        }

        Request::CommChannelMembers {
            id,
            session_id: req_session_id,
            channel,
        } => {
            handle_comm_channel_members(
                id,
                req_session_id,
                channel,
                ctx.client_event_tx,
                ctx.swarm_members,
                ctx.channel_subscriptions,
            )
            .await;
        }

        Request::CommProposePlan {
            id,
            session_id: req_session_id,
            items,
        } => {
            handle_comm_propose_plan(
                id,
                req_session_id,
                items,
                ctx.client_event_tx,
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.shared_context,
                ctx.swarm_plans,
                ctx.swarm_coordinators,
                ctx.sessions,
                ctx.soft_interrupt_queues,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
                ctx.swarm_mutation_runtime,
            )
            .await;
        }

        Request::CommApprovePlan {
            id,
            session_id: req_session_id,
            proposer_session,
        } => {
            handle_comm_approve_plan(
                id,
                req_session_id,
                proposer_session,
                ctx.client_event_tx,
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.shared_context,
                ctx.swarm_plans,
                ctx.swarm_coordinators,
                ctx.sessions,
                ctx.soft_interrupt_queues,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
                ctx.swarm_mutation_runtime,
            )
            .await;
        }

        Request::CommRejectPlan {
            id,
            session_id: req_session_id,
            proposer_session,
            reason,
        } => {
            handle_comm_reject_plan(
                id,
                req_session_id,
                proposer_session,
                reason,
                ctx.client_event_tx,
                ctx.swarm_members,
                ctx.shared_context,
                ctx.swarm_coordinators,
                ctx.sessions,
                ctx.soft_interrupt_queues,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
                ctx.swarm_mutation_runtime,
            )
            .await;
        }

        Request::CommSeedGraph {
            id,
            session_id: req_session_id,
            mode,
            nodes,
        } => {
            super::super::super::comm_graph::handle_comm_seed_graph(
                id,
                req_session_id,
                mode,
                nodes,
                ctx.client_event_tx,
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.swarm_plans,
                ctx.swarm_coordinators,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
            )
            .await;
        }

        Request::CommExpandNode {
            id,
            session_id: req_session_id,
            node_id,
            children,
        } => {
            super::super::super::comm_graph::handle_comm_expand_node(
                id,
                req_session_id,
                node_id,
                children,
                ctx.client_event_tx,
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.swarm_plans,
                ctx.swarm_coordinators,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
            )
            .await;
        }

        Request::CommCompleteNode {
            id,
            session_id: req_session_id,
            node_id,
            artifact_json,
        } => {
            super::super::super::comm_graph::handle_comm_complete_node(
                id,
                req_session_id,
                node_id,
                artifact_json,
                ctx.client_event_tx,
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.swarm_plans,
                ctx.swarm_coordinators,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
            )
            .await;
        }

        Request::CommInjectGap {
            id,
            session_id: req_session_id,
            gate_id,
            nodes,
        } => {
            super::super::super::comm_graph::handle_comm_inject_gap(
                id,
                req_session_id,
                gate_id,
                nodes,
                ctx.client_event_tx,
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.swarm_plans,
                ctx.swarm_coordinators,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
            )
            .await;
        }

        Request::CommSpawn {
            id,
            session_id: req_session_id,
            working_dir,
            initial_message,
            request_nonce,
            spawn_mode,
            model,
            effort,
            label,
        } => {
            let spawn_mode = match parse_swarm_spawn_mode(id, spawn_mode, ctx.client_event_tx) {
                Some(spawn_mode) => spawn_mode,
                None => return Ok(DispatchOutcome::Handled),
            };
            handle_comm_spawn(
                id,
                req_session_id,
                working_dir,
                initial_message,
                request_nonce,
                spawn_mode,
                model,
                effort,
                label,
                ctx.client_event_tx,
                ctx.sessions,
                ctx.global_session_id,
                ctx.provider_template,
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.swarm_coordinators,
                ctx.swarm_plans,
                ctx.channel_subscriptions,
                ctx.channel_subscriptions_by_session,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
                ctx.mcp_pool,
                ctx.soft_interrupt_queues,
                ctx.swarm_mutation_runtime,
                ctx.client_connections,
            )
            .await;
        }

        Request::CommListModels {
            id,
            session_id: req_session_id,
        } => {
            super::super::super::comm_session::handle_comm_list_models(
                id,
                &req_session_id,
                ctx.sessions,
                ctx.provider_template,
                |event| {
                    let _ = (*ctx.client_event_tx).send(event);
                },
            )
            .await;
        }

        Request::CommStop {
            id,
            session_id: req_session_id,
            target_session,
            force,
        } => {
            handle_comm_stop(
                id,
                req_session_id,
                target_session,
                force.unwrap_or(false),
                ctx.client_event_tx,
                ctx.sessions,
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.swarm_coordinators,
                ctx.swarm_plans,
                ctx.channel_subscriptions,
                ctx.channel_subscriptions_by_session,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
                ctx.soft_interrupt_queues,
                ctx.swarm_mutation_runtime,
            )
            .await;
        }

        Request::CommAssignRole {
            id,
            session_id: req_session_id,
            target_session,
            role,
        } => {
            handle_comm_assign_role(
                id,
                req_session_id,
                target_session,
                role,
                ctx.client_event_tx,
                ctx.sessions,
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.swarm_coordinators,
                ctx.swarm_plans,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
                ctx.swarm_mutation_runtime,
            )
            .await;
        }

        Request::CommSummary {
            id,
            session_id: req_session_id,
            target_session,
            limit,
        } => {
            handle_comm_summary(
                id,
                req_session_id,
                target_session,
                limit,
                ctx.sessions,
                ctx.swarm_members,
                ctx.client_event_tx,
            )
            .await;
        }

        Request::CommStatus {
            id,
            session_id: req_session_id,
            target_session,
        } => {
            handle_comm_status(
                id,
                req_session_id,
                target_session,
                ctx.sessions,
                ctx.swarm_members,
                ctx.client_connections,
                ctx.file_touch,
                ctx.client_event_tx,
            )
            .await;
        }

        Request::CommReport {
            id,
            session_id: req_session_id,
            status,
            message,
            validation,
            follow_up,
            tldr,
        } => {
            let status = status.unwrap_or_else(|| "ready".to_string());
            let report = format_structured_completion_report(
                &message,
                validation.as_deref(),
                follow_up.as_deref(),
            );
            let detail = Some(truncate_detail(&message, 160));
            update_member_status_with_report_tldr(
                &req_session_id,
                &status,
                detail,
                Some(report),
                tldr,
                ctx.swarm_members,
                ctx.swarms_by_id,
                Some(ctx.event_history),
                Some(ctx.event_counter),
                Some(ctx.swarm_event_tx),
            )
            .await;
            let _ = (*ctx.client_event_tx).send(ServerEvent::CommReportResponse {
                id,
                status,
                message: "Report recorded and delivered to the coordinator when applicable."
                    .to_string(),
            });
        }

        Request::CommPlanStatus {
            id,
            session_id: req_session_id,
        } => {
            handle_comm_plan_status(
                id,
                req_session_id,
                ctx.swarm_members,
                ctx.swarm_plans,
                ctx.client_event_tx,
            )
            .await;
        }

        Request::CommReadContext {
            id,
            session_id: req_session_id,
            target_session,
        } => {
            handle_comm_read_context(
                id,
                req_session_id,
                target_session,
                ctx.sessions,
                ctx.swarm_members,
                ctx.client_event_tx,
            )
            .await;
        }

        Request::CommResyncPlan {
            id,
            session_id: req_session_id,
        } => {
            handle_comm_resync_plan(
                id,
                req_session_id,
                &CommResyncPlanContext {
                    client_event_tx: ctx.client_event_tx,
                    swarm_members: ctx.swarm_members,
                    swarms_by_id: ctx.swarms_by_id,
                    swarm_plans: ctx.swarm_plans,
                    swarm_coordinators: ctx.swarm_coordinators,
                    event_history: ctx.event_history,
                    event_counter: ctx.event_counter,
                    swarm_event_tx: ctx.swarm_event_tx,
                },
            )
            .await;
        }

        Request::CommAssignTask {
            id,
            session_id: req_session_id,
            target_session,
            task_id,
            message,
        } => {
            handle_comm_assign_task(
                id,
                req_session_id,
                target_session,
                task_id,
                message,
                ctx.client_event_tx,
                ctx.sessions,
                ctx.soft_interrupt_queues,
                ctx.client_connections,
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.swarm_plans,
                ctx.swarm_coordinators,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
                ctx.swarm_mutation_runtime,
            )
            .await;
        }

        Request::CommAssignNext {
            id,
            session_id: req_session_id,
            target_session,
            working_dir,
            prefer_spawn,
            spawn_if_needed,
            message,
            model,
            effort,
        } => {
            handle_comm_assign_next(
                id,
                req_session_id,
                target_session,
                working_dir,
                prefer_spawn,
                spawn_if_needed,
                message,
                model,
                effort,
                ctx.client_event_tx,
                ctx.sessions,
                ctx.global_session_id,
                ctx.provider_template,
                ctx.soft_interrupt_queues,
                ctx.client_connections,
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.swarm_plans,
                ctx.swarm_coordinators,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
                ctx.mcp_pool,
                ctx.swarm_mutation_runtime,
            )
            .await;
        }

        Request::CommTaskControl {
            id,
            session_id: req_session_id,
            action,
            task_id,
            target_session,
            message,
        } => {
            handle_comm_task_control(
                id,
                req_session_id,
                action,
                task_id,
                target_session,
                message,
                ctx.client_event_tx,
                ctx.sessions,
                ctx.soft_interrupt_queues,
                ctx.client_connections,
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.swarm_plans,
                ctx.swarm_coordinators,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
                ctx.swarm_mutation_runtime,
            )
            .await;
        }

        Request::CommSubscribeChannel {
            id,
            session_id: req_session_id,
            channel,
        } => {
            handle_comm_subscribe_channel(
                id,
                req_session_id,
                channel,
                ctx.client_event_tx,
                ctx.swarm_members,
                ctx.channel_subscriptions,
                ctx.channel_subscriptions_by_session,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
            )
            .await;
        }

        Request::CommUnsubscribeChannel {
            id,
            session_id: req_session_id,
            channel,
        } => {
            handle_comm_unsubscribe_channel(
                id,
                req_session_id,
                channel,
                ctx.client_event_tx,
                ctx.swarm_members,
                ctx.channel_subscriptions,
                ctx.channel_subscriptions_by_session,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
            )
            .await;
        }

        Request::CommAwaitMembers {
            id,
            session_id: req_session_id,
            target_status,
            session_ids: requested_ids,
            mode,
            timeout_secs,
            background,
            notify,
            wake,
        } => {
            handle_comm_await_members(
                id,
                req_session_id,
                target_status,
                requested_ids,
                mode,
                timeout_secs,
                background,
                notify,
                wake,
                CommAwaitMembersContext {
                    client_event_tx: ctx.client_event_tx,
                    swarm_members: ctx.swarm_members,
                    swarms_by_id: ctx.swarms_by_id,
                    swarm_event_tx: ctx.swarm_event_tx,
                    await_members_runtime: ctx.await_members_runtime,
                },
            )
            .await;
        }
        _ => anyhow::bail!("request routed to an incompatible handler"),
    }
    Ok(DispatchOutcome::Handled)
}
