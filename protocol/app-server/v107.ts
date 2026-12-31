// Generated from Rust App Server DTOs. Run pnpm generate in protocol/app-server. Do not edit.

/**
 * Complete public wire surface used by schema and client generation.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ProtocolMessage".
 */
export type ProtocolMessage =
  Request | HostUploadEnvelope | Response | Notification | ServerMessage | ClientReply;
/**
 * A single public method space, with no nested Runtime Client envelope.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Request".
 */
export type Request = {
  jsonrpc: JsonRpcVersion;
  id: AppServerRequestId;
} & Request1;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "JsonRpcVersion".
 */
export type JsonRpcVersion = '2.0';
/**
 * Integer request IDs use the JavaScript safe-integer range at admission.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AppServerRequestId".
 */
export type AppServerRequestId = string | number;
export type Request1 =
  | {
      method: 'mcp/catalog';
      params: {
        target: SourceTarget;
        /**
         * Exact Session for Client Workspace reads and stdio.
         */
        execution_session?: SessionId | null;
        id: McpServerId;
        expected_revision: string;
        kind: CatalogKind;
      };
    }
  | {
      method: 'skills/list';
      params: {
        target: SourceTarget;
        /**
         * Exact Session for a live Workspace projection.
         */
        execution_session?: SessionId | null;
        offset: number;
        limit: number;
        expected_revision?: string | null;
      };
    }
  | {
      method: 'skills/read';
      params: {
        target: SourceTarget;
        /**
         * Exact Session for a live Workspace projection.
         */
        execution_session?: SessionId | null;
        name: string;
        kind: SkillContentKind;
        offset: string;
        max_bytes: number;
        expected_revision?: string | null;
      };
    }
  | {
      method: 'command/exec';
      params: ExecParams;
    }
  | {
      method: 'command/exec/write';
      params: WriteParams;
    }
  | {
      method: 'command/exec/resize';
      params: {
        processId: string;
        size: TerminalSize;
      };
    }
  | {
      method: 'command/exec/terminate';
      params: {
        processId: string;
      };
    }
  | {
      method: 'fs/readFile';
      params: {
        sessionId: SessionId;
        path: string;
        offset: string;
        maxBytes: number;
        expectedRevision?: string | null;
      };
    }
  | {
      method: 'fs/readToolFile';
      params: {
        target: AttachmentTarget;
        agent_id?: AgentId | null;
        occurrence: RuntimeClientToolOccurrence;
        child_sequence?: number | null;
        path: string;
        officePdf?: boolean;
        offset: string;
        maxBytes: number;
        expectedRevision?: string | null;
      };
    }
  | {
      method: 'fs/writeFile';
      params: {
        sessionId: SessionId;
        path: string;
        dataBase64: string;
        expectedRevision?: string | null;
      };
    }
  | {
      method: 'fs/readDirectory';
      params: {
        sessionId: SessionId;
        path: string;
        offset: number;
        limit: number;
        expectedRevision?: string | null;
      };
    }
  | {
      method: 'fs/getMetadata';
      params: {
        sessionId: SessionId;
        path: string;
      };
    }
  | {
      method: 'fs/createDirectory';
      params: {
        sessionId: SessionId;
        path: string;
        recursive: boolean;
      };
    }
  | {
      method: 'fs/remove';
      params: {
        sessionId: SessionId;
        path: string;
        recursive: boolean;
        force: boolean;
      };
    }
  | {
      method: 'fs/move';
      params: {
        sessionId: SessionId;
        sourcePath: string;
        destinationPath: string;
      };
    }
  | {
      method: 'fs/copy';
      params: {
        sessionId: SessionId;
        sourcePath: string;
        destinationPath: string;
        recursive: boolean;
      };
    }
  | {
      method: 'fs/watch';
      params: {
        sessionId: SessionId;
        watchId: string;
        path: string;
      };
    }
  | {
      method: 'fs/unwatch';
      params: {
        watchId: string;
      };
    }
  | {
      method: 'thread/tools/stage';
      params: {
        previous?: HostCatalog | null;
        count: number;
        definitions: HostToolDefinition[];
      };
    }
  | {
      method: 'thread/tools/abort';
      params: {
        catalog: HostCatalog;
      };
    }
  | {
      method: 'thread/tools/read';
      params: {
        threadId: ConversationId;
        catalog: HostCatalog;
        offset: number;
      };
    }
  | {
      method: 'thread/read';
      params: {
        threadId: ConversationId;
      };
    }
  | {
      method: 'thread/loaded/list';
      params: {
        offset: number;
        limit: number;
      };
    }
  | {
      method: 'thread/list';
      params: {
        offset: number;
        limit: number;
        archived: boolean;
      };
    }
  | {
      method: 'thread/name/set';
      params: {
        threadId: ConversationId;
        name?: string | null;
      };
    }
  | {
      method: 'thread/archive';
      params: {
        threadId: ConversationId;
      };
    }
  | {
      method: 'thread/unarchive';
      params: {
        threadId: ConversationId;
      };
    }
  | {
      method: 'auxiliary/classify';
      params: {
        target: AttachmentTarget;
        submission: ClassificationSubmission;
      };
    }
  | {
      method: 'auxiliary/btw';
      params: {
        target: AttachmentTarget;
        submission: BtwSubmission;
      };
    }
  | {
      method: 'auxiliary/status';
      params: {
        target: AttachmentTarget;
        call_id: AuxiliaryCallId;
      };
    }
  | {
      method: 'auxiliary/result';
      params: {
        target: AttachmentTarget;
        call_id: AuxiliaryCallId;
        /**
         * Zero for inline results and the first temporary answer page.
         */
        page: number;
      };
    }
  | {
      method: 'auxiliary/cancel';
      params: {
        target: AttachmentTarget;
        call_id: AuxiliaryCallId;
      };
    }
  | {
      method: 'auxiliary/discard';
      params: {
        target: AttachmentTarget;
        call_id: AuxiliaryCallId;
      };
    }
  | {
      method: 'auxiliary/submissionLookup';
      params: {
        target: AttachmentTarget;
        correlation: CorrelationId;
        scope?: AuxiliaryAttribution | null;
      };
    }
  | {
      method: 'agent/artifactRead';
      params: {
        target: AttachmentTarget;
        agent_id: AgentId;
        artifact_id: ArtifactId;
        continuation?: ArtifactContinuation | null;
      };
    }
  | {
      method: 'agent/deliveryRead';
      params: {
        target: AttachmentTarget;
        agent_id: AgentId;
        locator: CanonicalContentLocator;
        delivery_index: number;
      };
    }
  | {
      method: 'agent/deliveryLocate';
      params: {
        target: AttachmentTarget;
        agent_id: AgentId;
        locator: CanonicalContentLocator;
        delivery_index: number;
      };
    }
  | {
      method: 'artifact/read';
      params: {
        target: AttachmentTarget;
        artifact_id: ArtifactId;
        continuation?: ArtifactContinuation | null;
      };
    }
  | {
      method: 'delivery/range';
      params: {
        target: AttachmentTarget;
        agent_id?: AgentId | null;
        locator: CanonicalContentLocator;
        delivery_index: number;
        offset: number;
        length: number;
      };
    }
  | {
      method: 'delivery/read';
      params: {
        target: AttachmentTarget;
        locator: CanonicalContentLocator;
        delivery_index: number;
      };
    }
  | {
      method: 'delivery/locate';
      params: {
        target: AttachmentTarget;
        locator: CanonicalContentLocator;
        delivery_index: number;
      };
    }
  | {
      method: 'delivery/cancel';
      params: {
        request_id: AppServerRequestId;
      };
    }
  | {
      method: 'session/uploadPrepare';
      params: {
        target: AttachmentTarget;
        operation_id: string;
        /**
         * One file per wire operation keeps committed receipts recoverable within a record.
         *
         * @minItems 1
         * @maxItems 1
         */
        files: [UploadMetadata];
      };
    }
  | {
      method: 'session/uploadStatus';
      params: {
        target: AttachmentTarget;
        operation_id: string;
      };
    }
  | {
      method: 'session/switchNode';
      params: {
        target: AttachmentTarget;
        node_id: SessionNodeId;
      };
    }
  | {
      method: 'session/projections';
      params: {
        target: AttachmentTarget;
        after: ProjectionActivationId;
        limit: number;
      };
    }
  | {
      method: 'session/trace';
      params: {
        target: AttachmentTarget;
        /**
         * @maxItems 128
         */
        records?: TraceCursor[];
        before?: TraceCursor | null;
        limit: number;
      };
    }
  | {
      method: 'session/traceLive';
      params: {
        target: AttachmentTarget;
        request_id?: RequestId | null;
        tool?: RuntimeClientToolOccurrence | null;
        after?: string | null;
      };
    }
  | {
      method: 'session/traceDetail';
      params: {
        target: AttachmentTarget;
        record_id: string;
      };
    }
  | {
      method: 'session/traceLocateWorkflow';
      params: {
        target: AttachmentTarget;
        run_id: WorkflowRunId;
      };
    }
  | {
      method: 'session/traceLocateTool';
      params: {
        target: AttachmentTarget;
        locator: TraceToolLocator;
      };
    }
  | {
      method: 'session/transcript';
      params: {
        target: AttachmentTarget;
        at: ConversationWindowAt;
        limit: number;
      };
    }
  | {
      method: 'session/turns';
      params: {
        target: AttachmentTarget;
        /**
         * Absent selects the newest native outline page.
         */
        offset?: number | null;
        limit: number;
      };
    }
  | {
      method: 'session/model';
      params: {
        target: AttachmentTarget;
      };
    }
  | {
      method: 'session/models';
      params: {
        target: AttachmentTarget;
      };
    }
  | {
      method: 'session/setModel';
      params: {
        target: AttachmentTarget;
        config: SessionModelConfig;
        /**
         * Explicitly recover an unchanged auxiliary selection whose model is unavailable.
         * Ordinary primary-model or profile edits must omit this opt-in.
         */
        recover_unavailable_auxiliary?: boolean | null;
      };
    }
  | {
      method: 'session/selectModel';
      params: {
        target: AttachmentTarget;
        choice: CatalogModelSelection;
      };
    }
  | {
      method: 'resources/read';
      params: {
        target: AttachmentTarget;
      };
    }
  | {
      method: 'context/compact';
      params: {
        target: AttachmentTarget;
        request_id: ManualCompactionRequestId;
        /**
         * Optional focus hints; the native owner bounds their UTF-8 bytes.
         */
        instructions?: string | null;
      };
    }
  | {
      method: 'workflow/scheduled/getRecovery';
      params: {
        session_id: SessionId;
        node_id: SessionNodeId;
        start_id: ScheduledWorkflowStartId;
        after_effect_ordinal: string;
        limit: number;
      };
    }
  | {
      method: 'workflow/scheduled/cancel';
      params: {
        session_id: SessionId;
        node_id: SessionNodeId;
        start_id: ScheduledWorkflowStartId;
      };
    }
  | {
      method: 'workflow/scheduled/reconcile';
      params: {
        session_id: SessionId;
        node_id: SessionNodeId;
        start_id: ScheduledWorkflowStartId;
        after_effect_ordinal: string;
        limit: number;
      };
    }
  | {
      method: 'schedule/catalog';
      params: {
        session_id?: SessionId | null;
        after?: ScheduleCatalogCursor | null;
        limit: number;
        query?: string | null;
      };
    }
  | {
      method: 'schedule/promptPage';
      params: {
        id: ScheduleId;
        revision: string;
        ordinal: number;
      };
    }
  | {
      method: 'schedule/list';
      params: {
        session_id: SessionId;
        node_id: SessionNodeId;
        offset: string;
        limit: number;
      };
    }
  | {
      method: 'schedule/get';
      params: {
        session_id: SessionId;
        node_id: SessionNodeId;
        id: ScheduleId;
      };
    }
  | {
      method: 'schedule/command';
      params: {
        session_id: SessionId;
        node_id: SessionNodeId;
        command: ScheduleCommand;
      };
    }
  | {
      method: 'goal/control';
      params: {
        target: AttachmentTarget;
        control: GoalControl;
      };
    }
  | {
      method: 'job/supervised';
      params: {
        target: AttachmentTarget;
        offset?: number;
      };
    }
  | {
      method: 'job/output';
      params: {
        target: AttachmentTarget;
        job_id: JobId;
        wait?: boolean;
        timeout_seconds?: string | null;
      };
    }
  | {
      method: 'job/kill';
      params: {
        target: AttachmentTarget;
        job_id: JobId;
        reason?: string | null;
      };
    }
  | {
      method: 'job/status';
      params: {
        target: AttachmentTarget;
        job_id: ToolExecutionId;
      };
    }
  | {
      method: 'job/list';
      params: {
        target: AttachmentTarget;
        active_only?: boolean;
        cursor?: string | null;
      };
    }
  | {
      method: 'job/wait';
      params: {
        target: AttachmentTarget;
        job_id: ToolExecutionId;
      };
    }
  | {
      method: 'job/cancel';
      params: {
        target: AttachmentTarget;
        job_id: ToolExecutionId;
      };
    }
  | {
      method: 'agent/answer';
      params: {
        target: AttachmentTarget;
        agent_id: AgentId;
        activation_id: SubagentId;
      };
    }
  | {
      method: 'agent/status';
      params: {
        target: AttachmentTarget;
        agent_id: AgentId;
      };
    }
  | {
      method: 'agent/list';
      params: {
        target: AttachmentTarget;
      };
    }
  | {
      method: 'agent/observeCancel';
      params: {
        request_id: AppServerRequestId;
      };
    }
  | {
      method: 'agent/observe';
      params: {
        target: AttachmentTarget;
        agent_id: AgentId;
        after?: AgentObservationCursor | null;
      };
    }
  | {
      method: 'agent/statistics';
      params: {
        target: AttachmentTarget;
        agent_id: AgentId;
      };
    }
  | {
      method: 'agent/sendMessage';
      params: {
        attachments: UploadReceipt[];
        target: AttachmentTarget;
        agent_id: AgentId;
        message: string;
      };
    }
  | {
      method: 'agent/wait';
      params: {
        target: AttachmentTarget;
        agent_id: AgentId;
      };
    }
  | {
      method: 'agent/interrupt';
      params: {
        target: AttachmentTarget;
        agent_id: AgentId;
      };
    }
  | {
      method: 'agent/trace';
      params: {
        target: AttachmentTarget;
        agent_id: AgentId;
        before?: TraceCursor | null;
        limit: number;
        /**
         * @maxItems 8
         */
        records?:
          | []
          | [TraceCursor]
          | [TraceCursor, TraceCursor]
          | [TraceCursor, TraceCursor, TraceCursor]
          | [TraceCursor, TraceCursor, TraceCursor, TraceCursor]
          | [TraceCursor, TraceCursor, TraceCursor, TraceCursor, TraceCursor]
          | [TraceCursor, TraceCursor, TraceCursor, TraceCursor, TraceCursor, TraceCursor]
          | [
              TraceCursor,
              TraceCursor,
              TraceCursor,
              TraceCursor,
              TraceCursor,
              TraceCursor,
              TraceCursor
            ]
          | [
              TraceCursor,
              TraceCursor,
              TraceCursor,
              TraceCursor,
              TraceCursor,
              TraceCursor,
              TraceCursor,
              TraceCursor
            ];
      };
    }
  | {
      method: 'agent/traceDetail';
      params: {
        target: AttachmentTarget;
        agent_id: AgentId;
        record_id: string;
      };
    }
  | {
      method: 'agent/traceLocateWorkflow';
      params: {
        target: AttachmentTarget;
        agent_id: AgentId;
        run_id: WorkflowRunId;
      };
    }
  | {
      method: 'agent/traceLocateTool';
      params: {
        target: AttachmentTarget;
        agent_id: AgentId;
        locator: TraceToolLocator;
      };
    }
  | {
      method: 'agent/transcript';
      params: {
        target: AttachmentTarget;
        agent_id: AgentId;
        at: ConversationWindowAt;
        limit: number;
      };
    }
  | {
      method: 'agent/turns';
      params: {
        target: AttachmentTarget;
        agent_id: AgentId;
        offset?: number | null;
        limit: number;
      };
    }
  | {
      method: 'initialize';
      params: InitializeParams;
    }
  | {
      method: 'server/info';
      params: {};
    }
  | {
      method: 'server/diagnostics';
      params: {};
    }
  | {
      method: 'session/exportPrepare';
      params: {
        session_id: SessionId;
      };
    }
  | {
      method: 'peer/status';
      params: {
        session_id: SessionId;
        addresses: string[];
      };
    }
  | {
      method: 'peer/setInbox';
      params: {
        session_id: SessionId;
        address: string;
        replies_only: boolean;
      };
    }
  | {
      method: 'peer/reply';
      params: {
        session_id: SessionId;
        address: string;
        target_address: string;
        message: string;
        request_id: string;
      };
    }
  | {
      method: 'fleet/receipt';
      params: {
        command: FleetCommand;
      };
    }
  | {
      method: 'fleet/list';
      params: {
        after?: string | null;
      };
    }
  | {
      method: 'fleet/resources';
      params: {
        after?: string | null;
      };
    }
  | {
      method: 'fleet/cleanupSession';
      params: {
        session_id: SessionId;
        expected_target_revision: string;
      };
    }
  | {
      method: 'fleet/board';
      params: {
        fleet_id: string;
        before?: string | null;
      };
    }
  | {
      method: 'fleet/task';
      params: {
        fleet_id: string;
        request: FleetTaskRequest;
      };
    }
  | {
      method: 'fleet/card';
      params: {
        fleet_id: string;
        request: FleetCardRequest;
      };
    }
  | {
      method: 'fleet/command';
      params: {
        command: FleetCommand;
      };
    }
  | {
      method: 'session/searchMessages';
      params: SessionSearchMessagesParams;
    }
  | {
      method: 'session/list';
      params: {
        query?: string | null;
        offset: number;
        limit: number;
      };
    }
  | {
      method: 'thread/start';
      params: {
        dynamicTools?: DynamicTools;
        settings: SessionPersistentState;
        input_references?: SessionInputReferences | null;
        submission?: boolean;
      };
    }
  | {
      method: 'session/read';
      params: {
        session_id: SessionId;
      };
    }
  | {
      method: 'session/history';
      params: {
        session_id: SessionId;
        node_id?: SessionNodeId | null;
        at: ConversationWindowAt;
        limit: number;
      };
    }
  | {
      method: 'session/traceHistory';
      params: {
        session_id: SessionId;
        node_id?: SessionNodeId | null;
        before?: TraceCursor | null;
        limit: number;
      };
    }
  | {
      method: 'session/traceSearch';
      params: {
        session_id: SessionId;
        node_id?: SessionNodeId | null;
        query: string;
        before?: TraceCursor | null;
        limit: number;
      };
    }
  | {
      method: 'session/traceHistoryDetail';
      params: {
        session_id: SessionId;
        node_id?: SessionNodeId | null;
        record_id: string;
      };
    }
  | {
      method: 'session/tracePage';
      params: {
        session_id: SessionId;
        node_id?: SessionNodeId | null;
        cut: CheckpointReadCut;
        domain: string;
        offset: number;
        limit: number;
      };
    }
  | {
      method: 'session/traceValueRead';
      params: {
        session_id: SessionId;
        node_id?: SessionNodeId | null;
        cut: CheckpointReadCut;
        domain: string;
        item_offset: number;
        /**
         * @maxItems 32
         */
        path: string[];
        offset: number;
        max_bytes: number;
      };
    }
  | {
      method: 'session/traceContentRead';
      params: {
        session_id: SessionId;
        node_id?: SessionNodeId | null;
        cut: CheckpointReadCut;
        content_ref: ContentRef;
        offset: number;
        max_bytes: number;
      };
    }
  | {
      method: 'session/workflowRunSnapshotHeader';
      params: {
        session_id: SessionId;
        node_id?: SessionNodeId | null;
        cut: CheckpointReadCut;
        run_id: WorkflowRunId;
      };
    }
  | {
      method: 'session/workflowRunSnapshotChunk';
      params: {
        session_id: SessionId;
        node_id?: SessionNodeId | null;
        cut: CheckpointReadCut;
        run_id: WorkflowRunId;
        offset: number;
        limit: number;
      };
    }
  | {
      method: 'session/workflowTraceNode';
      params: {
        session_id: SessionId;
        node_id?: SessionNodeId | null;
        cut: CheckpointReadCut;
        instance: WorkflowNodeInstance;
      };
    }
  | {
      method: 'session/historyContentRead';
      params: {
        session_id: SessionId;
        node_id?: SessionNodeId | null;
        cut: EntryReadCut;
        content_ref: ContentRef;
        offset: number;
        max_bytes: number;
      };
    }
  | {
      method: 'session/historyPage';
      params: {
        session_id: SessionId;
        node_id?: SessionNodeId | null;
        cut: EntryReadCut;
        domain: string;
        offset: number;
        limit: number;
      };
    }
  | {
      method: 'session/historyValueRead';
      params: {
        session_id: SessionId;
        node_id?: SessionNodeId | null;
        cut: EntryReadCut;
        domain: string;
        item_offset: number;
        /**
         * @maxItems 32
         */
        path: string[];
        offset: number;
        max_bytes: number;
      };
    }
  | {
      method: 'session/statistics';
      params: {
        session_id: SessionId;
        node_id?: SessionNodeId | null;
      };
    }
  | {
      method: 'session/summary';
      params: {
        session_id: SessionId;
      };
    }
  | {
      method: 'session/name';
      params: {
        session_id: SessionId;
        name: string;
      };
    }
  | {
      method: 'session/node';
      params: {
        session_id: SessionId;
        node_id: SessionNodeId;
      };
    }
  | {
      method: 'session/nodeOriginHistory';
      params: {
        session_id: SessionId;
        node_id: SessionNodeId;
        limit: number;
      };
    }
  | {
      method: 'session/nodeValueRead';
      params: {
        reference: SessionNodeValueRef;
        offset: number;
        max_bytes: number;
      };
    }
  | {
      method: 'session/tree';
      params: {
        session_id: SessionId;
        offset: number;
        limit: number;
      };
    }
  | {
      method: 'session/boundaries';
      params: {
        target: AttachmentTarget;
        offset: number;
        limit: number;
      };
    }
  | {
      method: 'session/messageBoundary';
      params: {
        session_id: SessionId;
        node_id: SessionNodeId;
        boundary: CanonicalContentLocator;
      };
    }
  | {
      method: 'session/messageVersions';
      params: {
        session_id: SessionId;
        node_id: SessionNodeId;
        offset: number;
        limit: number;
      };
    }
  | {
      method: 'session/forkProjection';
      params: {
        session_id: SessionId;
        node_id?: SessionNodeId | null;
        ledger: LedgerFrontier;
        activation: ProjectionActivationId;
      };
    }
  | {
      method: 'thread/fork';
      params: {
        session_id: SessionId;
        node_id?: SessionNodeId | null;
        surface_revision: SurfaceRevision;
        boundary: CanonicalContentLocator;
        side: LineageSide;
      };
    }
  | {
      method: 'session/branch';
      params: {
        session_id: SessionId;
        node_id: SessionNodeId;
        surface_revision: SurfaceRevision;
        boundary: CanonicalContentLocator;
        side: LineageSide;
      };
    }
  | {
      method: 'session/deletePreview';
      params: {
        session_id: SessionId;
      };
    }
  | {
      method: 'session/delete';
      params: {
        session_id: SessionId;
        expected_target_revision: string;
      };
    }
  | {
      method: 'session/recoverDeletion';
      params: {
        session_id: SessionId;
      };
    }
  | {
      method: 'thread/resume';
      params: {
        threadId: ConversationId;
      };
    }
  | {
      method: 'session/retryInitialization';
      params: {
        session_id: SessionId;
        node_id?: SessionNodeId | null;
      };
    }
  | {
      method: 'session/submissionIntent';
      params: {
        session_id: SessionId;
        node_id: SessionNodeId;
      };
    }
  | {
      method: 'session/editorRead';
      params: {
        locator: EditorLocator;
        block_index: number;
        offset: number;
        max_bytes: number;
      };
    }
  | {
      method: 'session/detach';
      params: {
        target: AttachmentTarget;
      };
    }
  | {
      method: 'session/attachmentStatus';
      params: {
        session_id: SessionId;
      };
    }
  | {
      method: 'conversation/changes';
      params: {
        target: AttachmentTarget;
        offset: number;
        attempt_id: AttemptId;
      };
    }
  | {
      method: 'conversation/changeDiff';
      params: {
        target: AttachmentTarget;
        attempt_id: AttemptId;
        index: number;
      };
    }
  | {
      method: 'conversation/contentRead';
      params: {
        target: AttachmentTarget;
        agent_id?: AgentId | null;
        content_ref: ContentRef;
        offset: number;
        max_bytes: number;
      };
    }
  | {
      method: 'conversation/checkpointValueRead';
      params: {
        target: AttachmentTarget;
        agent_id?: AgentId | null;
        cut: CheckpointReadCut;
        domain: string;
        item_offset: number;
        /**
         * @maxItems 32
         */
        path: string[];
        offset: number;
        max_bytes: number;
      };
    }
  | {
      method: 'conversation/checkpointPage';
      params: {
        target: AttachmentTarget;
        agent_id?: AgentId | null;
        cut: CheckpointReadCut;
        domain: string;
        offset: number;
        limit: number;
      };
    }
  | {
      method: 'conversation/workflowRunSnapshotHeader';
      params: {
        target: AttachmentTarget;
        agent_id?: AgentId | null;
        cut?: CheckpointReadCut | null;
        run_id: WorkflowRunId;
      };
    }
  | {
      method: 'conversation/workflowRunSnapshotChunk';
      params: {
        target: AttachmentTarget;
        agent_id?: AgentId | null;
        cut?: CheckpointReadCut | null;
        run_id: WorkflowRunId;
        offset: number;
        limit: number;
      };
    }
  | {
      method: 'conversation/workflowTraceNode';
      params: {
        target: AttachmentTarget;
        agent_id?: AgentId | null;
        cut: CheckpointReadCut;
        instance: WorkflowNodeInstance;
      };
    }
  | {
      method: 'session/checkpoint';
      params: {
        target: AttachmentTarget;
        /**
         * Bounded loaded Trace identities to repair at the same snapshot cut.
         *
         * @maxItems 8
         */
        trace_records?:
          | []
          | [TraceCursor]
          | [TraceCursor, TraceCursor]
          | [TraceCursor, TraceCursor, TraceCursor]
          | [TraceCursor, TraceCursor, TraceCursor, TraceCursor]
          | [TraceCursor, TraceCursor, TraceCursor, TraceCursor, TraceCursor]
          | [TraceCursor, TraceCursor, TraceCursor, TraceCursor, TraceCursor, TraceCursor]
          | [
              TraceCursor,
              TraceCursor,
              TraceCursor,
              TraceCursor,
              TraceCursor,
              TraceCursor,
              TraceCursor
            ]
          | [
              TraceCursor,
              TraceCursor,
              TraceCursor,
              TraceCursor,
              TraceCursor,
              TraceCursor,
              TraceCursor,
              TraceCursor
            ];
      };
    }
  | {
      method: 'session/subscribe';
      params: {
        target: AttachmentTarget;
        after_cursor: RuntimeClientCursor;
      };
    }
  | {
      method: 'turn/start';
      params: {
        target: AttachmentTarget;
        inputId: string;
        content: UserInputBlock[];
      };
    }
  | {
      method: 'turn/steer';
      params: {
        target: AttachmentTarget;
        inputId: string;
        expectedTurnId: AttemptId;
        content: UserInputBlock[];
      };
    }
  | {
      method: 'inbound/queue';
      params: {
        target: AttachmentTarget;
        inputId: string;
        content: UserInputBlock[];
      };
    }
  | {
      method: 'inbound/submissionLookup';
      params: {
        target: AttachmentTarget;
        inputId: string;
      };
    }
  | {
      method: 'inbound/edit';
      params: {
        target: AttachmentTarget;
        editId: string;
        expected: PendingInboundRef;
        text: string;
      };
    }
  | {
      method: 'inbound/remove';
      params: {
        target: AttachmentTarget;
        expected: PendingInboundRef;
      };
    }
  | {
      method: 'inbound/steer';
      params: {
        target: AttachmentTarget;
        expectedTurnId: AttemptId;
        scope: PendingSteerScope;
      };
    }
  | {
      method: 'turn/interrupt';
      params: {
        target: AttachmentTarget;
        turnId: AttemptId;
      };
    }
  | {
      method: 'session/effectiveConfiguration';
      params: {
        target: AttachmentTarget;
      };
    }
  | {
      method: 'session/effectiveConfigurationValueRead';
      params: {
        target: AttachmentTarget;
        reference: EffectiveFieldRef;
        offset: number;
        max_bytes: number;
      };
    }
  | {
      method: 'session/effectiveConfigurationPage';
      params: {
        target: AttachmentTarget;
        revision: string;
        field: EffectiveFieldName;
        offset: number;
        limit: number;
      };
    }
  | {
      method: 'configuration/sourcesRead';
      params: {
        target: SourceTarget;
      };
    }
  | {
      method: 'model/probe';
      params: {
        target: SourceTarget;
        model: ModelRef;
        source: ModelProbeSource;
      };
    }
  | {
      method: 'hooks/list';
      params: {
        target: SourceTarget;
        execution_session?: SessionId | null;
      };
    }
  | {
      method: 'hooks/read';
      params: {
        id: string;
        target: SourceTarget;
        execution_session?: SessionId | null;
      };
    }
  | {
      method: 'hooks/write';
      params: {
        id: string;
        expected_revision: string;
        action: HookAction;
        target: SourceTarget;
        execution_session?: SessionId | null;
      };
    }
  | {
      method: 'mcp/sourceRead';
      params: {
        cursor?: string | null;
        target: SourceTarget;
        execution_session: SessionId;
      };
    }
  | {
      method: 'mcp/oauth';
      params: {
        id: McpServerId;
        target: SourceTarget;
        url: string;
        grant: string;
        action: OauthAction;
      };
    }
  | {
      method: 'python/workbench';
      params: {
        target: SourceTarget;
        execution_session?: SessionId | null;
        scope: PythonSourceScope;
        name: string;
        action: PythonAction;
      };
    }
  | {
      method: 'mcp/probe';
      params: {
        target: SourceTarget;
        /**
         * Exact Session for Client Workspace reads and stdio.
         */
        execution_session?: SessionId | null;
        id: McpServerId;
        expected_revision: string;
      };
    }
  | {
      method: 'configuration/sourcePage';
      params: {
        target: SourceTarget;
        revision: string;
        field: SourceFieldName;
        offset: number;
        limit: number;
      };
    }
  | {
      method: 'configuration/sourceValueRead';
      params: {
        target: SourceTarget;
        reference: SourceFieldRef;
        offset: number;
        max_bytes: number;
      };
    }
  | {
      method: 'workflow/documentBegin';
      params: {
        target: SourceTarget;
        byte_length: number;
        sha256: string;
      };
    }
  | {
      method: 'workflow/documentWrite';
      params: {
        target: SourceTarget;
        reference: WorkflowDocumentRef;
        offset: number;
        data: string;
      };
    }
  | {
      method: 'workflow/documentFinish';
      params: {
        target: SourceTarget;
        reference: WorkflowDocumentRef;
      };
    }
  | {
      method: 'workflow/documentRead';
      params: {
        target: SourceTarget;
        reference: WorkflowDocumentRef;
        offset: number;
        max_bytes: number;
      };
    }
  | {
      method: 'workflow/documentRelease';
      params: {
        target: SourceTarget;
        reference: WorkflowDocumentRef;
      };
    }
  | {
      method: 'workflow/checkReportRead';
      params: {
        target: SourceTarget;
        reference: WorkflowCheckReportRef;
        offset: number;
        max_bytes: number;
      };
    }
  | {
      method: 'workflow/checkReportRelease';
      params: {
        target: SourceTarget;
        reference: WorkflowCheckReportRef;
      };
    }
  | {
      method: 'workflow/list';
      params: {
        target: SourceTarget;
      };
    }
  | {
      method: 'workflow/read';
      params: {
        target: SourceTarget;
        id: WorkflowId;
      };
    }
  | {
      method: 'workflow/modelChoices';
      params: {
        target: SourceTarget;
        query: WorkflowModelChoicesQuery;
        expected_revision?: string | null;
      };
    }
  | {
      method: 'tools/catalog';
      params: {
        target: SourceTarget;
        /**
         * Exact Session authorized to list executable Client sources.
         */
        execution_session?: SessionId | null;
        source?: string | null;
        cursor?: WorkflowToolCatalogCursor | null;
        refresh?: boolean;
        expected_scope?: SourceScope | null;
      };
    }
  | {
      method: 'workflow/analyze';
      params: {
        target: SourceTarget;
        id: WorkflowId;
        document: WorkflowDocumentRef;
        generation: string;
        query?: WorkflowAnalysisQuery | null;
      };
    }
  | {
      method: 'workflow/check';
      params: {
        target: SourceTarget;
        id: WorkflowId;
        document: WorkflowDocumentRef;
        /**
         * A User (Global) file's explicit Workspace dependency context. A
         * Workspace file is always checked in its own Workspace.
         */
        context?: string | null;
        explain?: boolean;
      };
    }
  | {
      method: 'plugin/list';
      params: PluginList;
    }
  | {
      method: 'plugin/refresh';
      params: PluginRefresh;
    }
  | {
      method: 'configuration/sourceWrite';
      params: {
        target: SourceTarget;
        execution_session?: SessionId | null;
        expected_revision: string;
        mutation: SourceMutation;
      };
    }
  | {
      method: 'session/settings';
      params: {
        session_id: SessionId;
      };
    }
  | {
      method: 'session/resourcesUpload';
      params: ResourceUpload;
    }
  | {
      method: 'session/inputsWrite';
      params: {
        /**
         * Consume a staged resource set in place of `session_resources`.
         */
        resource_upload?: string | null;
        session_id: SessionId;
        plugin_edit?: SessionPluginEdit | null;
        expected_revision: number;
        session_config?: SessionInputChange | null;
        session_resources?: SessionInputChange2 | null;
      };
    }
  | {
      method: 'session/settingsValueRead';
      params: {
        session_id: SessionId;
        reference: SessionSettingsRef;
        offset: number;
        max_bytes: number;
      };
    }
  | {
      method: 'configuration/reconcile';
      params: {
        target: SourceTarget;
      };
    }
  | {
      method: 'session/configurationValueRead';
      params: {
        session_id: SessionId;
        reference: SessionApplicationRef;
        offset: number;
        max_bytes: number;
      };
    }
  | {
      method: 'session/configuration';
      params: {
        session_id: SessionId;
      };
    };
/**
 * Native source authority. A Session is never an authoring target.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceTarget".
 */
export type SourceTarget =
  | {
      kind: 'user';
    }
  | {
      directory: string;
      kind: 'workspace';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionId".
 */
export type SessionId = string;
/**
 * Identifies an MCP server bound to the runtime.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "McpServerId".
 */
export type McpServerId = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CatalogKind".
 */
export type CatalogKind =
  | ('tools' | 'resources' | 'templates')
  | {
      tools_page: ToolCatalogCursor;
    }
  | {
      resources_page: ToolCatalogCursor;
    }
  | {
      templates_page: ToolCatalogCursor;
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SkillContentKind".
 */
export type SkillContentKind = 'instructions' | 'metadata';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ConversationId".
 */
export type ConversationId = string;
/**
 * Process-local live composition identity. Never a durable or transport identity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeIncarnationId".
 */
export type RuntimeIncarnationId = string;
/**
 * The identity of one Runtime Client attachment.
 *
 * Distinct from [`ConversationId`], [`AttemptId`], [`RuntimeClientCursor`],
 * and request ids: one attachment is one client session, and reconnecting
 * always receives a new attachment identity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AttachmentId".
 */
export type AttachmentId = string;
/**
 * Identifies an Agent independently of its finite activations.
 * For a continuable child, this is the durable Agent-domain identity of
 * its child Conversation and remains unchanged across resume.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentId".
 */
export type AgentId = string;
/**
 * A message address or a committed Workflow manifest. Only delivery readers
 * may dereference the latter, under the owning Conversation's journal cut.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CanonicalContentLocator".
 */
export type CanonicalContentLocator =
  | {
      sequence: number;
      type: 'by_workflow_delivery';
    }
  | {
      message_id: MessageId;
      type: 'by_message_id';
    }
  | {
      position: number;
      type: 'by_ledger_position';
    };
/**
 * Identifies a committed canonical message block.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "MessageId".
 */
export type MessageId = string;
/**
 * A stable index identifying one content block within the ordered content
 * list of the canonical message being assembled.
 *
 * Streaming facts (text deltas, reasoning deltas, provider continuation
 * state, tool-call content) reference the block they belong to by this
 * index, so interleaved and multiple blocks remain unambiguous without
 * exposing any provider-specific block id type.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ContentBlockIndex".
 */
export type ContentBlockIndex = number;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CorrelationId".
 */
export type CorrelationId = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ClassificationInput".
 */
export type ClassificationInput =
  | {
      text: string;
      mode: 'text';
    }
  | {
      message_id: MessageId;
      mode: 'history';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliaryCallId".
 */
export type AuxiliaryCallId = string;
/**
 * Bounded consumer-defined attribution, never execution authority.
 *
 * Purpose names, activation causes and business references use this same text
 * contract. Consumers own their vocabulary; adding a consumer does not change
 * the Store schema. Values must not contain prompts, output or secrets.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliaryAttribution".
 */
export type AuxiliaryAttribution = string;
/**
 * Identifies a durable artifact produced or referenced by the runtime.
 *
 * An artifact is identified by an opaque runtime-owned id, never by a
 * local filesystem path: paths are executor concerns and are not a
 * universal durable artifact identity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ArtifactId".
 */
export type ArtifactId = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionNodeId".
 */
export type SessionNodeId = string;
/**
 * Checkpoint activation order, independent of the Ledger and Journal domains.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ProjectionActivationId".
 */
export type ProjectionActivationId = string;
/**
 * Opaque Trace-only exclusive boundary, valid only in its conversation.
 *
 * It is not a live cursor, a transcript cursor, an Event Journal sequence,
 * a Request ID, or an artifact ID. Clients order by it and page with it;
 * they never parse it.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceCursor".
 */
export type TraceCursor = string;
/**
 * Identifies one actual provider-neutral model request.
 *
 * A request identity is distinct from an attempt, turn, retry ordinal,
 * and Event Journal sequence. Primary requests derive the `request:`
 * namespace from immutable [`RequestIdentity`](crate::model::snapshot::RequestIdentity).
 * Auxiliary requests allocate the separate `req_` `UUIDv7` namespace with
 * [`RequestId::generate_auxiliary`]. Each physical retry is a distinct
 * request. Identity alone grants no execution permission.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RequestId".
 */
export type RequestId = string;
/**
 * Identifies one attempt to execute an agent manifest.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AttemptId".
 */
export type AttemptId = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduledWorkflowStartId".
 */
export type ScheduledWorkflowStartId = string;
/**
 * Provider/model-issued opaque correlation string, scoped to a request/publication.
 * Not a rustX global identity: canonical ownership uses `ToolCallOccurrenceRef`.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolCallId".
 */
export type ToolCallId = string;
/**
 * Identifies a tool definition in the capability set.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolId".
 */
export type ToolId = string;
/**
 * Bounded windows positioned by native Turn identity or by a captured read cut.
 * Append-only live growth preserves a cut; mutation invalidates it.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ConversationWindowAt".
 */
export type ConversationWindowAt =
  | {
      type: 'latest';
    }
  | {
      before: TranscriptCursor;
      cut?: ConversationReadCut | null;
      type: 'older';
    }
  | {
      after: TranscriptCursor;
      cut: ConversationReadCut;
      type: 'newer';
    }
  | {
      id: ConversationTurnId;
      cut: ConversationReadCut;
      type: 'turn';
    }
  | {
      ordinal: number;
      cut: ConversationReadCut;
      type: 'turn_ordinal';
    }
  | {
      locator: CanonicalContentLocator;
      cut?: ConversationReadCut | null;
      type: 'canonical';
    }
  | {
      id: MessageId;
      cut?: ConversationReadCut | null;
      type: 'message';
    };
/**
 * A durable transcript cursor.
 *
 * This cursor belongs to the transcript ordering spine. It is deliberately
 * distinct from the Runtime Client observation cursor, the Event Journal
 * sequence, and the inbound mailbox sequence.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TranscriptCursor".
 */
export type TranscriptCursor = string;
/**
 * The identity of one Model Profile declared by a model.
 *
 * The runtime assigns no meaning to the name: `fast`, `precise`, `creative`,
 * `thinking-32k`, and `deep` are all just names whose behaviour is exactly
 * the profile's output default and
 * `request_params`.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelProfileId".
 */
export type ModelProfileId = string;
/**
 * Manual compaction correlation: 1..64 ASCII letters, digits, underscores or hyphens; not an idempotency key.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ManualCompactionRequestId".
 */
export type ManualCompactionRequestId = string;
/**
 * Opaque within the authenticated `ProductRoot`.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduleId".
 */
export type ScheduleId = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduleMutation".
 */
export type ScheduleMutation =
  | {
      title: string;
      rrule: string;
      target: SessionTarget;
      prompt?: string | null;
      workflow_id?: WorkflowId | null;
      workflow_arguments?: unknown;
      type: 'create';
    }
  | {
      id: ScheduleId;
      revision: string;
      action: ScheduleAction;
      title?: string | null;
      rrule?: string | null;
      target?: SessionTarget | null;
      active?: boolean | null;
      prompt?: string | null;
      workflow_id?: WorkflowId | null;
      workflow_arguments?: unknown;
      type: 'edit';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionTarget".
 */
export type SessionTarget = 'this_session' | 'new_once' | 'new';
/**
 * The configured workflow identity.
 *
 * This is both the catalog key and the eventual model-facing Tool name. It
 * is deliberately not repeated inside YAML.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowId".
 */
export type WorkflowId = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduleAction".
 */
export type ScheduleAction = 'update' | 'delete';
/**
 * Typed Runtime Client control; an existing-state mutation always names its observation.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "GoalControl".
 */
export type GoalControl =
  | {
      action: 'show';
    }
  | {
      objective: string;
      budget?: number;
      action: 'create';
    }
  | {
      expected: GoalRef;
      mutation: GoalMutation;
      action: 'mutate';
    };
/**
 * Shared lifecycle actions. Only a user control can adjust the budget.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "GoalMutation".
 */
export type GoalMutation =
  | {
      action: 'pause';
    }
  | {
      action: 'resume';
    }
  | {
      reason: string;
      action: 'block';
    }
  | {
      action: 'complete';
    }
  | {
      objective: string;
      action: 'edit';
    }
  | {
      rounds: number;
      action: 'budget';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "JobId".
 */
export type JobId = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolExecutionId".
 */
export type ToolExecutionId = string;
/**
 * Identifies one finite activation owned by an Agent, or one finite
 * Workflow child execution.
 *
 * Repeated native Agent activations have distinct `SubagentId`s while
 * retaining the same durable `AgentId`. This is not an OS pid: process
 * identity or PID reuse can never establish durable ownership or proof
 * of physical settlement.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SubagentId".
 */
export type SubagentId = string;
/**
 * The external cursor of the Runtime Client observation stream.
 *
 * A cursor identifies one position in the externally visible
 * `RuntimeClientEvent` sequence: cursor `C` means "every Runtime Client
 * event through event `C` has been applied to the snapshot". It is:
 *
 * - monotonic within the Runtime Client observation stream;
 * - **not** an alias of `u64`;
 * - **not** the mailbox [`InboundSequence`];
 * - **not** [`RuntimeEventEnvelope::sequence`](crate::events::types::RuntimeEventEnvelope);
 * - **not** any future Event Journal sequence;
 * - owned by the runtime observation stream, so it survives attachment
 *   detach/reconnect;
 * - independent of its numeric representation: protocol versioning never
 *   derives anything from cursor encoding.
 *
 * Cursor allocation is committed by exactly one linearization owner (the
 * Runtime Client projection) together with event publication; overflow
 * fails explicitly and never wraps.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientCursor".
 */
export type RuntimeClientCursor = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "FleetAction".
 */
export type FleetAction =
  | {
      fleet_id: string;
      expected_revision: string;
      kind: 'start';
    }
  | {
      fleet_id: string;
      expected_revision: string;
      interrupt: boolean;
      kind: 'stop';
    }
  | {
      fleet_id: string;
      run_id: string;
      target: BoardTarget;
      body: string;
      files?: BoardFile[];
      kind: 'post';
    }
  | {
      name: string;
      max_active_members: number;
      kind: 'create';
    }
  | {
      fleet_id: string;
      session_id: SessionId;
      conversation_id: ConversationId;
      kind: 'join';
    }
  | {
      fleet_id: string;
      expected_revision: string;
      membership_id: string;
      kind: 'remove';
    }
  | {
      fleet_id: string;
      expected_revision: string;
      source: string;
      target: string;
      enabled: boolean;
      kind: 'set_edge';
    }
  | {
      fleet_id: string;
      expected_revision: string;
      max_active_members: number;
      kind: 'set_limit';
    }
  | {
      fleet_id: string;
      expected_revision: string;
      kind: 'disband';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BoardTarget".
 */
export type BoardTarget =
  | {
      kind: 'all';
    }
  | {
      membership_ids: string[];
      kind: 'members';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "FleetTaskRequest".
 */
export type FleetTaskRequest =
  | {
      after?: string | null;
      kind: 'list';
    }
  | {
      task_id: string;
      kind: 'inspect';
    }
  | {
      operation_id: string;
      title: string;
      description?: string;
      kind: 'create';
    }
  | {
      operation_id: string;
      task_id: string;
      expected_revision: number;
      title: string;
      description: string;
      kind: 'edit';
    }
  | {
      operation_id: string;
      task_id: string;
      expected_revision: number;
      kind: 'claim';
    }
  | {
      operation_id: string;
      task_id: string;
      expected_revision: number;
      membership_id: string;
      kind: 'assign';
    }
  | {
      operation_id: string;
      task_id: string;
      expected_revision: number;
      progress: string;
      kind: 'progress';
    }
  | {
      operation_id: string;
      task_id: string;
      expected_revision: number;
      kind: 'release';
    }
  | {
      operation_id: string;
      task_id: string;
      expected_revision: number;
      kind: 'complete';
    }
  | {
      operation_id: string;
      task_id: string;
      expected_revision: number;
      kind: 'cancel';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "FleetCardRequest".
 */
export type FleetCardRequest =
  | {
      after?: string | null;
      limit?: number | null;
      kind: 'list';
    }
  | {
      membership_id: string;
      kind: 'describe';
    }
  | {
      operation_id: string;
      expected_revision: number;
      membership_id: string;
      name?: string | null;
      duties?: string | null;
      supplemental?: string | null;
      kind: 'update';
    }
  | {};
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "DynamicTools".
 */
export type DynamicTools = HostToolDefinition[] | HostCatalog;
/**
 * Strict TOML source for one Session, with diagnostics that omit its value.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionConfigContent".
 */
export type SessionConfigContent = string;
/**
 * An exact package choice or an explicit disable at Session scope.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionPluginOverride".
 */
export type SessionPluginOverride =
  | {
      kind: 'bind';
      reference: PluginPin;
    }
  | {
      kind: 'disabled';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginSourceScope".
 */
export type PluginSourceScope = 'user' | 'workspace';
/**
 * A host binding slot or immediate installation directory name.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginBindingKey".
 */
export type PluginBindingKey = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginRelease".
 */
export type PluginRelease =
  | {
      kind: 'version';
      version: string;
    }
  | {
      kind: 'unversioned';
    };
/**
 * The identity of one exact historical Conversation Surface state.
 *
 * A revision is a monotonic counter in its own identity domain. The empty
 * Surface of a new conversation is [`SurfaceRevision::INITIAL`] (`0`), and
 * every accepted [`SurfaceOp`] advances it by exactly one, so revision `n`
 * is precisely "the Surface after the first `n` accepted operations".
 *
 * A revision is deliberately **not** a `MessageId`, an `AttemptId`, a
 * `RuntimeClientCursor`, an `InboundSequence`, an Event Journal sequence,
 * or a `CapabilityRevision`: none of those identify a Surface state, and
 * none of them may be substituted for one.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SurfaceRevision".
 */
export type SurfaceRevision = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ContentSource".
 */
export type ContentSource =
  | {
      component: CanonicalContentComponent;
      locator: CanonicalContentLocator;
      block_index: ContentBlockIndex;
      type: 'canonical_message_block';
    }
  | {
      component: PublicationContentComponent;
      stream_id: PublicationStreamId;
      message_id: MessageId;
      attempt_id: AttemptId;
      turn_id: TurnId;
      publication_request_id: RequestId;
      block_index: ContentBlockIndex;
      type: 'live_publication_prefix';
    }
  | {
      journal_sequence: number;
      type: 'configuration_instructions';
    }
  | {
      journal_sequence: number;
      type: 'configuration_catalog';
    };
/**
 * Exact deterministic component of one immutable canonical message.
 * Metadata encodings omit content payload fields; loading them merges metadata
 * into the corresponding message/block without replacing already loaded bytes.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CanonicalContentComponent".
 */
export type CanonicalContentComponent =
  ('payload' | 'block_metadata') | 'message_metadata' | 'todo_effects';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PublicationContentComponent".
 */
export type PublicationContentComponent = 'payload' | 'block_metadata';
/**
 * Identifies one user-facing publication stream (Issue #108, FND-03).
 *
 * A publication stream is the durable release plane of exactly one
 * provider request: it is the identity under which committed-for-release
 * frames are staged, under which the publication terminal marker
 * commits, and under which the stream settles exactly once as canonical,
 * unaccepted, or incomplete. It is deliberately distinct from
 * [`RequestId`] (the provider execution fact) and from [`MessageId`]
 * (the canonical conversation fact), because publication durability is
 * a separate plane from both.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PublicationStreamId".
 */
export type PublicationStreamId = string;
/**
 * Identifies one turn within an attempt.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TurnId".
 */
export type TurnId = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ContentRepresentation".
 */
export type ContentRepresentation =
  ('utf8_text' | 'raw_json_utf8' | 'binary_bytes') | 'canonical_json_v1';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionNodeValueField".
 */
export type SessionNodeValueField = 'origin_source_message';
/**
 * Inclusive canonical commit position, independent of Journal and activation order.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "LedgerFrontier".
 */
export type LedgerFrontier = string;
/**
 * Which history prefix a lineage operation retains.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "LineageSide".
 */
export type LineageSide = 'before' | 'after';
/**
 * Clients author text and reference completed server receipts only.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "UserInputBlock".
 */
export type UserInputBlock =
  | {
      /**
       * The text content.
       */
      text: string;
      type: 'text';
    }
  | {
      session_id: SessionId;
      batch_id: string;
      token: string;
      name: string;
      type: 'upload';
    };
/**
 * One running-turn promotion of queued rows into steering.
 *
 * `Row` is compare-and-set on one occurrence. `All` reclassifies every
 * eligible queued row through the observed sequence. Neither mints an identity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PendingSteerScope".
 */
export type PendingSteerScope =
  | {
      expected: PendingInboundRef;
      kind: 'row';
    }
  | {
      through: InboundSequence;
      kind: 'all';
    };
/**
 * A conversation-scoped inbound sequence number.
 *
 * The sequence identifies one item of the conversation's inbound ordering
 * domain. It is **not**
 * [`RuntimeEventEnvelope`](rustx_types::events::types::RuntimeEventEnvelope)`::sequence`
 * and is never allocated from the Event Journal sequence; the durable
 * Pending Inbound Inbox owns allocation, and the first successful
 * acceptance of a conversation receives `1`.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InboundSequence".
 */
export type InboundSequence = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EffectiveFieldName".
 */
export type EffectiveFieldName =
  | 'process_bindings'
  | 'application'
  | 'adopted_binding'
  | 'source_revisions'
  | 'generation'
  | 'document'
  | 'root_agent'
  | 'model_timeout'
  | 'tool_deadline'
  | 'child_capacity'
  | 'approval_mode'
  | 'provenance'
  | 'resources'
  | 'available_tools'
  | 'session_model'
  | 'effective_model'
  | 'admitted_attempt';
/**
 * A fully qualified `provider/model` catalog reference.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelRef".
 */
export type ModelRef = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HookAction".
 */
export type HookAction =
  | {
      rule: HookRule;
      kind: 'save';
    }
  | {
      kind: 'delete';
    }
  | {
      enabled: boolean;
      kind: 'set_enabled';
    }
  | {
      grant: WorkspaceHookGrant;
      kind: 'authorize';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HookPhase".
 */
export type HookPhase =
  | 'session_start'
  | 'user_prompt_submit'
  | 'before_model_request'
  | 'pre_tool_use'
  | 'post_tool_use'
  | 'stop'
  | 'after_run';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HookHandler".
 */
export type HookHandler =
  | {
      /**
       * @minItems 1
       */
      argv: [string, ...string[]];
      cwd?: string | null;
      env?: {
        [k: string]: string;
      };
      sensitive_env?: {
        [k: string]: EnvironmentReference;
      };
      type: 'command';
    }
  | {
      server: McpServerId;
      tool: string;
      arguments: {
        [k: string]: unknown;
      };
      type: 'mcp_tool';
    };
/**
 * A validated reference, written as `$ENV_VAR` only in declared secret fields.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EnvironmentReference".
 */
export type EnvironmentReference = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "OauthAction".
 */
export type OauthAction =
  | {
      kind: 'status';
    }
  | {
      client_id?: string | null;
      scopes?: string[];
      kind: 'begin';
    }
  | {
      flow: string;
      redirect: string;
      kind: 'redirect';
    }
  | {
      flow: string;
      kind: 'finish';
    }
  | {
      flow: string;
      kind: 'cancel';
    }
  | {
      kind: 'disconnect';
    };
/**
 * The two authored source roots provisioned by the Client's host.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PythonSourceScope".
 */
export type PythonSourceScope = 'user' | 'workspace';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PythonAction".
 */
export type PythonAction =
  | {
      kind: 'list';
    }
  | {
      kind: 'read';
    }
  | {
      files: {
        [k: string]: string;
      };
      revision?: string | null;
      kind: 'save';
    }
  | {
      revision: string;
      kind: 'delete';
    }
  | {
      measure: boolean;
      kind: 'status';
    }
  | {
      token: string;
      kind: 'prepare';
    }
  | {
      token: string;
      kind: 'rebuild';
    }
  | {
      kind: 'clean';
    }
  | {
      token: string;
      revision: string;
      kind: 'inspect';
    }
  | {
      token: string;
      revision: string;
      tool: string;
      arguments: {
        [k: string]: unknown;
      };
      kind: 'run';
    }
  | {
      token: string;
      kind: 'cancel';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceFieldName".
 */
export type SourceFieldName =
  | 'target'
  | 'process_policy_impacts'
  | 'process_bindings'
  | 'application'
  | 'prospective_approval_mode'
  | 'prospective_resources'
  | 'prospective_diagnostic'
  | 'absent_resource_revision'
  | 'resource_revisions'
  | 'resolved'
  | 'session_models'
  | 'provenance'
  | 'user'
  | 'workspace'
  | 'user_repair'
  | 'workspace_repair'
  | 'repair_sequence'
  | 'user_resource_root'
  | 'global_guidance'
  | 'workspace_guidance'
  | 'workspace_resource_root'
  | 'runtime_root'
  | 'user_mcp'
  | 'workspace_mcp'
  | 'agents'
  | 'user_models'
  | 'workspace_models'
  | 'resolved_models'
  | 'builtin_agents';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowModelChoicesQuery".
 */
export type WorkflowModelChoicesQuery =
  | {
      offset: number;
      type: 'models';
    }
  | {
      model: ModelRef;
      offset: number;
      type: 'profiles';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceScope".
 */
export type SourceScope = 'user' | 'workspace' | 'session';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowConsumerField".
 */
export type WorkflowConsumerField =
  | {
      name: string;
      kind: 'template_variable';
    }
  | {
      name: string;
      kind: 'code_variable';
    }
  | {
      kind: 'transform_input';
    }
  | {
      kind: 'content_offset';
    }
  | {
      kind: 'list_filter_value';
    }
  | {
      kind: 'list_extract';
    }
  | {
      kind: 'classifier_instruction';
    }
  | {
      index: number;
      kind: 'classifier_class';
    }
  | {
      group: number;
      index: number;
      kind: 'aggregate_variable';
    }
  | {
      index: number;
      kind: 'message';
    }
  | {
      kind: 'task';
    }
  | {
      kind: 'arguments';
    }
  | {
      kind: 'review_content';
    }
  | {
      case_id: string;
      kind: 'condition';
    }
  | {
      case_id: string;
      kind: 'condition_variable';
    }
  | {
      kind: 'return_output';
    }
  | {
      index: number;
      kind: 'loop_variable';
    }
  | {
      kind: 'break_condition';
    }
  | {
      kind: 'break_condition_variable';
    }
  | {
      kind: 'iteration_iterator';
    }
  | {
      kind: 'iteration_output';
    }
  | {
      index: number;
      kind: 'assigner_value';
    };
/**
 * Exact authored position within a value construction or predicate.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowExpressionStep".
 */
export type WorkflowExpressionStep =
  | {
      key: string;
      kind: 'field';
    }
  | {
      index: number;
      kind: 'item';
    }
  | {
      kind: 'value';
    }
  | {
      kind: 'left';
    }
  | {
      kind: 'right';
    }
  | {
      kind: 'predicate';
    }
  | {
      index: number;
      kind: 'predicate_at';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginListTarget".
 */
export type PluginListTarget =
  | {
      kind: 'user';
    }
  | {
      directory: string;
      execution_session?: SessionId | null;
      kind: 'workspace';
    }
  | {
      session_id: SessionId;
      kind: 'session';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginSection".
 */
export type PluginSection = 'references' | 'resources' | 'skills' | 'mcp' | 'diagnostics';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceMutation".
 */
export type SourceMutation =
  | {
      document: string;
      kind: 'global_guidance';
    }
  | {
      document?: string | null;
      kind: 'workspace_guidance';
    }
  | {
      document: string;
      kind: 'repair_config';
    }
  | {
      id: McpServerId;
      authored?: McpWrite | null;
      kind: 'mcp';
    }
  | {
      mutation: ConfigMutation;
      kind: 'config';
    }
  | {
      name: SubagentName;
      authored?: NamedAgentProfileDocument | null;
      kind: 'agent';
    }
  | {
      name: string;
      authored: SkillDisplayWrite;
      upload?: SkillIconUpload | null;
      kind: 'skill_display';
    }
  | {
      name: string;
      paused: boolean;
      kind: 'skill_paused';
    }
  | {
      name: string;
      kind: 'skill_delete';
    }
  | {
      from: SourceScope;
      operation: TransferOperation;
      resource: ResourceTransfer;
      kind: 'resource_transfer';
    }
  | {
      operation: PluginDirectoryOperation;
      kind: 'plugin_directory';
    }
  | {
      id: WorkflowId;
      edit: WorkflowEdit;
      kind: 'workflow';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "McpAuth".
 */
export type McpAuth =
  | {
      token: EnvironmentReference;
      kind: 'bearer';
    }
  | {
      grant: string;
      kind: 'stored_bearer';
    }
  | {
      grant: string;
      kind: 'oauth';
    };
/**
 * The transport an `mcpServers` entry selects explicitly.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "McpTransportType".
 */
export type McpTransportType = 'http' | 'stdio';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ConfigMutation".
 */
export type ConfigMutation =
  | {
      id: string;
      authored?: ProviderWrite | null;
      unit: 'provider';
    }
  | {
      id: string;
      unit: 'restore_provider';
    }
  | {
      id: string;
      authored?: Model | null;
      unit: 'model';
    }
  | {
      authored?: ModelLayer | null;
      unit: 'root_model';
    }
  | {
      binding: PluginBindingKey;
      authored?: PluginPackageLayer | null;
      unit: 'plugin_package';
    }
  | {
      binding: PluginBindingKey;
      raw_server: string;
      raw_tool?: string | null;
      permissions?: ResourcePermissionSet | null;
      unit: 'plugin_mcp_policy';
    }
  | {
      authored?: TimePreference | null;
      unit: 'time';
    }
  | {
      authored?: AgentId | null;
      unit: 'agent_identity';
    }
  | {
      authored?: string | null;
      unit: 'description';
    }
  | {
      authored?: TimeoutLayer | null;
      unit: 'model_timeout';
    }
  | {
      authored?: ToolDeadlineLayer | null;
      unit: 'tool_deadline';
    }
  | {
      authored?: SubagentsLayer | null;
      unit: 'capacity';
    }
  | {
      authored?: ExecutionPermissionMode | null;
      unit: 'approval';
    }
  | {
      name: string;
      authored?: string | null;
      unit: 'environment';
    }
  | {
      authored?: AppServerPolicy | null;
      unit: 'app_server';
    };
/**
 * The model interaction protocol an adapter must speak.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelProtocol".
 */
export type ModelProtocol = 'openai_chat_completions' | 'openai_responses' | 'anthropic_messages';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CredentialEdit".
 */
export type CredentialEdit =
  | {
      kind: 'retain';
    }
  | {
      variable: string;
      kind: 'environment';
    }
  | {
      value: string;
      kind: 'literal';
    };
/**
 * One semantic content modality of a model capability set.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Modality".
 */
export type Modality = 'text' | 'image' | 'file';
/**
 * Which max-token field spelling a Chat Completions service accepts.
 *
 * This is a real structural translation difference between
 * OpenAI-compatible services, not a provider wire value: the two spellings
 * are mutually exclusive and both are runtime-protected.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ChatMaxTokensField".
 */
export type ChatMaxTokensField = 'max_completion_tokens' | 'max_tokens';
/**
 * Whether a Chat Completions service supports streaming usage options.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ChatStreamUsage".
 */
export type ChatStreamUsage = 'supported' | 'unsupported';
/**
 * Assistant-message field used to replay canonical reasoning through an
 * OpenAI-compatible Chat Completions dialect.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ChatReasoningReplay".
 */
export type ChatReasoningReplay = 'reasoning' | 'reasoning_content' | 'omit';
/**
 * The in-band tool protocol a Chat Completions model speaks.
 *
 * This is a real protocol difference between OpenAI-compatible services,
 * not a provider wire value. Most services emit tool calls only through the
 * structured `tool_calls` field. Some model families additionally have a
 * *reserved in-band* tool syntax that the serving stack is supposed to parse
 * out of the generated text; when that parse fails, the reserved markup
 * leaks into ordinary content or reasoning and the request terminates as if
 * the model had simply answered.
 *
 * Declaring the dialect is what allows the adapter to recognize such a leak
 * as malformed tool intent instead of guessing from arbitrary text. Nothing
 * is ever inferred from a provider name or a base URL hostname.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ChatToolProtocol".
 */
export type ChatToolProtocol = 'native' | 'qwen_xml';
/**
 * How the `OpenAI` Responses protocol operates with provider storage.
 *
 * Stored requests provider retention and continues by `previous_response_id`.
 * If the response reports `store: false`, the original output items are used
 * instead. Stateless always continues by preserved output items (encrypted
 * reasoning or a provider's original plaintext reasoning).
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ResponsesStorageMode".
 */
export type ResponsesStorageMode = 'stored' | 'stateless';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelOutput".
 */
export type ModelOutput =
  | {
      mode: 'catalog_default';
    }
  | {
      tokens: number;
      mode: 'limit';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliaryModelAuthoring".
 */
export type AuxiliaryModelAuthoring =
  | {
      profile?: AuxiliaryProfileAuthoring;
      request_params?: RequestParams;
      max_output_tokens?: ModelOutput | null;
      mode: 'session';
    }
  | {
      model: ModelRef;
      profile?: AuxiliaryProfileAuthoring;
      request_params?: RequestParams;
      max_output_tokens?: ModelOutput | null;
      mode: 'explicit';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliaryProfileAuthoring".
 */
export type AuxiliaryProfileAuthoring =
  | {
      mode: 'lowest';
    }
  | {
      mode: 'model_default';
    }
  | {
      id: ModelProfileId;
      mode: 'explicit';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "IdleLiveness".
 */
export type IdleLiveness =
  | {
      mode: 'disabled';
    }
  | {
      seconds: string;
      mode: 'window';
    };
/**
 * The runtime-wide execution-permission mode.
 *
 * Modes are built into Rust and are not extensible through TOML presets.
 * Changing mode never changes Tool Registry membership, model-facing names,
 * tool Schema, MCP discovery, or capability selection.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ExecutionPermissionMode".
 */
export type ExecutionPermissionMode = 'plan' | 'automatic' | 'full_access';
/**
 * The canonical typed name of one admitted subagent definition.
 *
 * The keyspace is deliberately narrow: lowercase ASCII letters, digits,
 * `-`, and `_`, starting with a letter. A name is the model-facing routing
 * token, the durable ownership identity, and the Runtime Client projection
 * identity, so an ambiguous or shell-shaped spelling is rejected at the
 * configuration boundary rather than normalized later.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SubagentName".
 */
export type SubagentName = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RoleCapability".
 */
export type RoleCapability = 'read' | 'edit' | 'terminal' | 'background' | 'extensions';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SkillIconMediaType".
 */
export type SkillIconMediaType = 'image/png' | 'image/jpeg' | 'image/webp' | 'image/svg+xml';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TransferOperation".
 */
export type TransferOperation = 'copy' | 'move';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ResourceTransfer".
 */
export type ResourceTransfer =
  | {
      source: WorkflowId;
      destination: WorkflowId;
      family: 'workflow';
    }
  | {
      source: SubagentName;
      destination: SubagentName;
      family: 'agent';
    }
  | {
      source: McpServerId;
      destination: McpServerId;
      family: 'mcp';
    }
  | {
      source: string;
      destination: string;
      family: 'skill';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginDirectoryOperation".
 */
export type PluginDirectoryOperation =
  | {
      binding: PluginBindingKey;
      source: PluginDirectorySource;
      kind: 'import';
    }
  | {
      binding: PluginBindingKey;
      expected_installation: string;
      kind: 'remove';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginDirectorySource".
 */
export type PluginDirectorySource =
  | {
      directory: string;
      kind: 'server';
    }
  | {
      workspace: string;
      execution_session?: SessionId | null;
      relative_directory: string;
      kind: 'client';
    };
/**
 * One whole-file Workflow mutation of the exact file the mutation names.
 *
 * The surrounding source write carries the destination's expected
 * revision: the absent revision for `create` and `copy`, the exact current
 * revision for `replace` and `delete`.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowEdit".
 */
export type WorkflowEdit =
  | {
      description: string;
      exposure?: ToolExposure | null;
      display?: WorkflowDisplay | null;
      operation: 'create';
    }
  | {
      document: WorkflowDocumentRef;
      operation: 'replace';
    }
  | {
      source: WorkflowId;
      source_revision: string;
      operation: 'copy';
    }
  | {
      operation: 'delete';
    };
/**
 * A preference cannot enable or disable its owning group.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolExposure".
 */
export type ToolExposure = 'direct' | 'code_mode';
/**
 * A connection holds one upload. It expires after 60 seconds of inactivity.
 * Creation or replacement consumes the ID once, including on validation failure.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ResourceUpload".
 */
export type ResourceUpload =
  | {
      byte_length: number;
      sha256: string;
      action: 'begin';
    }
  | {
      upload_id: string;
      offset: number;
      data: string;
      action: 'chunk';
    }
  | {
      upload_id: string;
      action: 'cancel';
    };
/**
 * An omitted field makes no edit. Clearing reveals the current lower layer.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionInputChange".
 */
export type SessionInputChange =
  | {
      operation: 'clear';
    }
  | {
      operation: 'replace';
      content: SessionConfigContent;
    }
  | {
      operation: 'reference';
      content: SessionInputReference;
    };
/**
 * An omitted field makes no edit. Clearing reveals the current lower layer.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionInputChange2".
 */
export type SessionInputChange2 =
  | {
      operation: 'clear';
    }
  | {
      operation: 'replace';
      content: SessionResources;
    }
  | {
      operation: 'reference';
      content: SessionInputReference;
    };
/**
 * The complete upload envelope: JSON-RPC version, correlation identifier, and
 * one closed method.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HostUploadEnvelope".
 */
export type HostUploadEnvelope = {
  /**
   * The JSON-RPC version.
   */
  jsonrpc: '2.0';
  /**
   * Integer request IDs use the JavaScript safe-integer range at admission.
   */
  id: string | number;
} & (
  | {
      method: 'item/tool/result/begin';
      params: HostUploadBeginParams;
    }
  | {
      method: 'item/tool/result/descriptors';
      params: HostUploadDescriptorsParams;
    }
  | {
      method: 'item/tool/result/chunk';
      params: HostUploadChunkParams;
    }
  | {
      method: 'item/tool/result/end';
      params: HostUploadEndParams;
    }
  | {
      method: 'item/tool/result/abort';
      params: HostUploadAbortParams;
    }
);
/**
 * Success and failure are exclusive, including on deserialization.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Response".
 */
export type Response = Success | Failure;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "MethodResult".
 */
export type MethodResult =
  | {
      hits: MessageSearchHit[];
      next_cursor?: string | null;
      indexing: boolean;
      type: 'session_search_messages';
    }
  | {
      status?: PeerStatus | null;
      type: 'peer_status';
    }
  | {
      status: PeerStatus;
      type: 'peer_inbox';
    }
  | {
      receipt: PeerReceipt;
      type: 'peer_reply';
    }
  | {
      outcome?: FleetOutcome | null;
      type: 'fleet_receipt';
    }
  | {
      page: ResourcePage;
      type: 'fleet_resources';
    }
  | {
      fleets: Fleet[];
      next?: string | null;
      type: 'fleets';
    }
  | {
      page: BoardPage;
      type: 'fleet_board';
    }
  | {
      result: FleetTaskResult;
      type: 'fleet_task';
    }
  | {
      result: FleetCardResult;
      type: 'fleet_card';
    }
  | {
      outcome: FleetOutcome;
      type: 'fleet_command';
    }
  | {
      duplicate: boolean;
      type: 'host_upload_accepted';
    }
  | {
      page: SkillPage;
      authority: WorkspaceCatalogAuthority;
      type: 'skills';
    }
  | {
      content: SkillContent;
      type: 'skill_content';
    }
  | {
      result: ExecResult;
      type: 'command_exec';
    }
  | {
      type: 'environment_accepted';
    }
  | {
      chunk: FileChunk;
      type: 'file_chunk';
    }
  | {
      metadata: FileMetadata;
      type: 'file_metadata';
    }
  | {
      page: DirectoryPage;
      type: 'directory_page';
    }
  | {
      catalog: HostCatalog;
      type: 'thread_tools_staged';
    }
  | {
      type: 'thread_tools_aborted';
    }
  | {
      catalog: HostCatalog;
      definitions: HostToolDefinition[];
      type: 'thread_tools_page';
    }
  | {
      thread: Thread;
      type: 'thread';
    }
  | {
      data: ThreadSummary[];
      next_offset?: number | null;
      type: 'threads';
    }
  | {
      data: ThreadStatusEntry[];
      next_offset?: number | null;
      type: 'loaded_threads';
    }
  | {
      acceptance?: InboundAcceptance | null;
      gate?: HookSubmissionStatus | null;
      type: 'inbound_submission';
    }
  | {
      turnId: AttemptId;
      disposition: TurnInputDisposition;
      message_id: MessageId;
      inbound_sequence: InboundSequence;
      type: 'turn_input_accepted';
    }
  | {
      recovery?: ScheduledWorkflowRecovery | null;
      type: 'scheduled_workflow_recovery';
    }
  | {
      data_base64?: string | null;
      type: 'schedule_prompt_page';
    }
  | {
      page: ScheduleCatalogPage;
      type: 'schedule_catalog';
    }
  | {
      schedules: ScheduleValue[];
      next_offset?: string | null;
      type: 'schedules';
    }
  | {
      schedule?: ScheduleValue | null;
      type: 'schedule';
    }
  | {
      result: ScheduleCommandResult;
      type: 'schedule_command';
    }
  | {
      summary?: ChangesSummary | null;
      type: 'workspace_changes';
    }
  | {
      comparison?: FileComparison | null;
      type: 'workspace_change_diff';
    }
  | {
      receipt: AuxiliarySubmissionReceipt;
      type: 'auxiliary_submitted';
    }
  | {
      status: AuxiliaryStatus;
      type: 'auxiliary_status';
    }
  | {
      result?: AuxiliaryResult | null;
      type: 'auxiliary_result';
    }
  | {
      lookup: AuxiliarySubmissionLookup;
      type: 'auxiliary_submission_lookup';
    }
  | {
      accepted: boolean;
      type: 'auxiliary_cancelled';
    }
  | {
      discarded: boolean;
      type: 'auxiliary_discarded';
    }
  | {
      file: SessionFileReference;
      version: string;
      bytes: number;
      offset: number;
      eof: boolean;
      data: string;
      type: 'session_file_range';
    }
  | {
      file: SessionFileReference;
      data: string;
      type: 'session_file_bytes';
    }
  | {
      accepted: boolean;
      type: 'delivery_cancel';
    }
  | {
      file: SessionFileReference;
      /**
       * Absolute path in the server's filesystem namespace.
       */
      path: string;
      /**
       * Lossless decimal device/inode of the verified regular leaf.
       */
      device: string;
      inode: string;
      type: 'session_file_location';
    }
  | {
      download: ArchiveDownloadDescriptor;
      type: 'session_archive';
    }
  | {
      outcome: PendingMutationOutcome;
      type: 'inbound_mutation';
    }
  | {
      data: string;
      page?: ArtifactPage | null;
      type: 'artifact_bytes';
    }
  | {
      download: ArchiveDownloadDescriptor;
      type: 'artifact_download';
    }
  | {
      transfer: UploadDescriptor;
      type: 'upload_prepared';
    }
  | {
      outcome: UploadOutcome;
      type: 'upload_status';
    }
  | {
      snapshot: ServerDiagnostics;
      type: 'diagnostics';
    }
  | {
      compaction?: RuntimeClientCompactionView | null;
      type: 'context_compacted';
    }
  | {
      type: 'context_compaction_skipped';
    }
  | {
      page: ProjectionPage;
      type: 'projections';
    }
  | {
      page: TracePage;
      /**
       * Complete input prefix examined; resubmit any remaining interests.
       */
      refreshed: number;
      type: 'trace';
    }
  | {
      observation: TraceLiveInspection;
      type: 'trace_live';
    }
  | {
      location?: TraceToolLocation | null;
      type: 'trace_tool_location';
    }
  | {
      location?: TraceWorkflowLocation | null;
      type: 'trace_workflow_location';
    }
  | {
      conversation_id: ConversationId;
      window: ConversationWindow;
      type: 'session_history';
    }
  | {
      conversation_id: ConversationId;
      read_cut: CheckpointReadCut;
      statistics: ConversationStatistics;
      occupancy?: RuntimeClientContextOccupancy | null;
      type: 'session_statistics';
    }
  | {
      conversation_id: ConversationId;
      page: TracePage;
      type: 'session_trace_history';
    }
  | {
      conversation_id: ConversationId;
      page: CheckpointPage;
      type: 'session_trace_history_detail';
    }
  | {
      window: ConversationWindow;
      type: 'transcript_window';
    }
  | {
      page: ObservedTurnPage;
      type: 'conversation_turns';
    }
  | {
      reference?: GoalRef | null;
      type: 'goal_mutation';
    }
  | {
      jobs: JobSnapshot[];
      next_offset?: number | null;
      type: 'supervised_jobs';
    }
  | {
      result: JobOutput;
      type: 'job_output';
    }
  | {
      result: JobKill;
      type: 'job_kill';
    }
  | {
      page: RuntimeClientJobPage;
      type: 'job_page';
    }
  | {
      job_id: ToolExecutionId;
      type: 'job_cancellation_accepted';
    }
  | {
      agent_id: AgentId;
      activation_id?: SubagentId | null;
      type: 'agent_interruption_accepted';
    }
  | {
      job_id: ToolExecutionId;
      state: BackgroundLifecycle;
      type: 'job_outcome';
    }
  | {
      accepted: boolean;
      type: 'agent_observe_cancelled';
    }
  | {
      observation: AgentObservation;
      type: 'agent_observe';
    }
  | {
      receipt: unknown;
      type: 'agent_answer';
    }
  | {
      metrics: AgentStatistics;
      type: 'agent_statistics';
    }
  | {
      agent_id: AgentId;
      activation_id: SubagentId;
      resumed: boolean;
      type: 'agent_message';
    }
  | {
      agent_id: AgentId;
      activation_id?: SubagentId | null;
      outcome?: SubagentState | null;
      type: 'agent_wait';
    }
  | {
      /**
       * Opaque process-owner identity, stable across transport reconnects. Not permission.
       */
      authority_id: string;
      protocol_version: number;
      capabilities: ServerCapabilities;
      type: 'initialized';
    }
  | {
      capabilities: ServerCapabilities;
      type: 'server_info';
    }
  | {
      session: SessionSnapshot;
      type: 'session';
    }
  | {
      page: EditorPage;
      type: 'editor_page';
    }
  | {
      thread: Thread;
      session: SessionSnapshot;
      editor?: EditorLocator | null;
      durability_diagnostic?: string | null;
      type: 'session_transition';
    }
  | {
      summary: SessionSummary;
      type: 'session_summary';
    }
  | {
      sessions: SessionSummary[];
      next_offset?: number | null;
      type: 'sessions';
    }
  | {
      node: SessionNodeObservation;
      type: 'node';
    }
  | {
      chunk: SessionNodeValueChunk;
      type: 'node_value_chunk';
    }
  | {
      nodes: SessionNodeObservation[];
      next_offset?: number | null;
      type: 'tree';
    }
  | {
      /**
       * The identity of one exact historical Conversation Surface state.
       *
       * A revision is a monotonic counter in its own identity domain. The empty
       * Surface of a new conversation is [`SurfaceRevision::INITIAL`] (`0`), and
       * every accepted [`SurfaceOp`] advances it by exactly one, so revision `n`
       * is precisely "the Surface after the first `n` accepted operations".
       *
       * A revision is deliberately **not** a `MessageId`, an `AttemptId`, a
       * `RuntimeClientCursor`, an `InboundSequence`, an Event Journal sequence,
       * or a `CapabilityRevision`: none of those identify a Surface state, and
       * none of them may be substituted for one.
       */
      surface_revision: string;
      boundaries: SessionUserMessageBoundaryObservation[];
      next_offset?: number | null;
      type: 'boundaries';
    }
  | {
      boundary?: SessionMessageVersion | null;
      type: 'session_message_boundary';
    }
  | {
      page: SessionMessageVersionsPage;
      type: 'session_message_versions';
    }
  | {
      result: RuntimeClientSessionDeletionResult;
      type: 'deletion';
    }
  | {
      target: AttachmentTarget;
      configuration_revision?: string | null;
      attachment_kind: AttachmentKind;
      observation_source: ObservationSource2;
      type: 'attached';
    }
  | {
      target?: AttachmentTarget | null;
      configuration_revision?: string | null;
      type: 'attachment_status';
    }
  | {
      type: 'submission_intent_accepted';
    }
  | {
      chunk: ContentChunk;
      type: 'content_chunk';
    }
  | {
      page: CheckpointPage;
      type: 'domain_page';
    }
  | {
      chunk: CheckpointValueChunk;
      type: 'checkpoint_value_chunk';
    }
  | {
      page: CheckpointPage;
      type: 'checkpoint_page';
    }
  | {
      header?: WorkflowRunSnapshotHeader | null;
      type: 'workflow_run_snapshot_header';
    }
  | {
      chunk?: WorkflowRunSnapshotChunk | null;
      type: 'workflow_run_snapshot_chunk';
    }
  | {
      node?: WorkflowTraceNode | null;
      type: 'workflow_trace_node';
    }
  | {
      checkpoint: RuntimeClientCheckpoint;
      type: 'checkpoint';
    }
  | {
      type: 'detached';
    }
  | {
      registration_id: string;
      target: AttachmentTarget;
      after_cursor: RuntimeClientCursor;
      /**
       * Durable Journal frontier captured before subscription. Absent for an empty Journal.
       */
      journal_through?: string | null;
      type: 'subscribed';
    }
  | {
      message_id: MessageId;
      inbound_sequence: InboundSequence;
      type: 'inbound_accepted';
    }
  | {
      attempt_id: AttemptId;
      type: 'cancellation_accepted';
    }
  | {
      interaction: InteractionRef;
      type: 'interaction_settled';
    }
  | {
      chunk: EffectiveValueChunk;
      type: 'configuration_value_chunk';
    }
  | {
      page: EffectivePage;
      type: 'configuration_page';
    }
  | {
      scope: string;
      version: string;
      type: 'configuration_receipt';
    }
  | {
      page: PluginInventoryPage;
      type: 'plugins';
    }
  | {
      result: PluginRefreshResult;
      type: 'plugin_refreshed';
    }
  | {
      revision: string;
      configuration_revision?: string | null;
      diagnostics?: PluginDiagnostic[];
      type: 'sources_written';
    }
  | {
      settings_revision: string;
      type: 'model_set';
    }
  | {
      projection: BoundedEffectiveConfiguration;
      type: 'effective_configuration';
    }
  | {
      outcome: ModelProbeOutcome;
      type: 'model_probe';
    }
  | {
      rule: HookRule;
      revision: string;
      grant?: WorkspaceHookGrant | null;
      type: 'hook_detail';
    }
  | {
      type: 'hook_written';
    }
  | {
      rules: CatalogRule[];
      type: 'hook_catalog';
    }
  | {
      authority: WorkspaceCatalogAuthority;
      plugins?: ResourceDefinition[];
      next_cursor?: string | null;
      source?: SourceView | null;
      type: 'mcp_source';
    }
  | {
      result: PythonOutcome;
      type: 'python_workbench';
    }
  | {
      result: OauthResult;
      type: 'mcp_oauth';
    }
  | {
      result: McpProbeResult;
      type: 'mcp_probe';
    }
  | {
      page: SourceFieldPage;
      type: 'source_page';
    }
  | {
      chunk: SourceValueChunk;
      type: 'source_value_chunk';
    }
  | {
      projection: BoundedSourceSettings;
      type: 'source_settings';
    }
  | {
      reference: WorkflowDocumentRef;
      type: 'workflow_document';
    }
  | {
      chunk: WorkflowDocumentChunk;
      type: 'workflow_document_chunk';
    }
  | {
      type: 'workflow_document_accepted';
    }
  | {
      library: WorkflowLibrary;
      type: 'workflow_library';
    }
  | {
      source: WorkflowSource;
      type: 'workflow_source';
    }
  | {
      choices: WorkflowModelChoices;
      type: 'workflow_model_choices';
    }
  | {
      catalog: WorkflowToolCatalog;
      type: 'workflow_tool_catalog';
    }
  | {
      report: WorkflowCheckReportRef;
      type: 'workflow_check';
    }
  | {
      chunk: WorkflowCheckReportChunk;
      type: 'workflow_check_report_chunk';
    }
  | {
      type: 'workflow_check_report_released';
    }
  | {
      report: WorkflowAnalysisReport;
      type: 'workflow_analysis';
    }
  | {
      projection?: BoundedSessionApplication | null;
      type: 'session_configuration';
    }
  | {
      chunk: SessionApplicationChunk;
      type: 'session_application_value_chunk';
    }
  | {
      chunk: SessionSettingsChunk;
      type: 'settings_value_chunk';
    }
  | {
      projection: BoundedSessionSettings;
      type: 'settings';
    }
  | {
      upload_id: string;
      type: 'resource_upload_accepted';
    }
  | {
      revision: number;
      type: 'session_inputs_written';
    };
/**
 * Canonical role of an indexed conversation message.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SearchMessageRole".
 */
export type SearchMessageRole = 'user' | 'assistant' | 'tool';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Access".
 */
export type Access = 'start' | 'reply';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Kind".
 */
export type Kind = 'message' | 'reply';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Delivery".
 */
export type Delivery = 'accepted' | 'queued' | 'steered';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InterruptStatus".
 */
export type InterruptStatus = 'idle' | 'pending' | 'failed' | 'unknown' | 'finished';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ResourceKind".
 */
export type ResourceKind = 'session' | 'workspace';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BoardSender".
 */
export type BoardSender =
  | {
      kind: 'user';
    }
  | {
      binding: FleetMember;
      name: string;
      kind: 'member';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "FleetTaskResult".
 */
export type FleetTaskResult =
  | {
      tasks: FleetTask[];
      next_after?: string | null;
      kind: 'list';
    }
  | {
      task: FleetTask;
      kind: 'task';
    }
  | {
      task: FleetTask;
      kind: 'conflict';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "FleetTaskStatus".
 */
export type FleetTaskStatus = 'pending' | 'in_progress' | 'completed' | 'cancelled';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Role".
 */
export type Role = 'member';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "NativeStatus".
 */
export type NativeStatus =
  | ('unavailable' | 'not_loaded' | 'idle' | 'system_error')
  | {
      active: {
        approval: boolean;
        user_input: boolean;
      };
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SkillDisplayIcon".
 */
export type SkillDisplayIcon =
  | {
      media_type: SkillIconMediaType;
      data_base64: string;
      kind: 'asset';
    }
  | {
      name: string;
      kind: 'iconify';
    };
/**
 * One typed generation-scoped Skill discovery fact.
 *
 * The variant declaration order, followed by the field order, **is** the
 * canonical diagnostic order: the derived [`Ord`] is the only sort key, so
 * no consumer can observe a filesystem-enumeration-dependent ordering.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SkillDiagnostic".
 */
export type SkillDiagnostic =
  | {
      /**
       * The source whose root is absent.
       */
      source: 'user' | 'workspace';
      /**
       * The resolved root path.
       */
      root: string;
      kind: 'source_root_missing';
    }
  | {
      /**
       * The source whose root is unusable.
       */
      source: 'user' | 'workspace';
      /**
       * The resolved root path.
       */
      root: string;
      kind: 'source_root_invalid';
    }
  | {
      /**
       * The source the candidate was found under.
       */
      source: 'user' | 'workspace';
      /**
       * The candidate package directory.
       */
      package: string;
      /**
       * Marker stamp when the entry was readable.
       */
      revision?: string | null;
      /**
       * The preserved typed validation cause.
       */
      cause:
        | {
            directory: string;
            cause: 'malformed_frontmatter';
          }
        | {
            directory: string;
            cause: 'invalid_description';
          }
        | {
            path: string;
            cause: 'unrepresentable_root';
          };
      kind: 'package_invalid';
    }
  | {
      source: SkillSource;
      package: string;
      kind: 'paused';
    }
  | {
      source: SkillSource;
      package: string;
      kind: 'decision_unavailable';
    }
  | {
      /**
       * One Skill source authority.
       *
       * A valid Workspace definition takes precedence over a User definition.
       */
      source: 'user' | 'workspace';
      /**
       * The instruction file as offered.
       */
      package: string;
      kind: 'package_warning';
    }
  | {
      /**
       * One Skill source authority.
       *
       * A valid Workspace definition takes precedence over a User definition.
       */
      source: 'user' | 'workspace';
      /**
       * The contested logical Skill identity.
       */
      name: string;
      /**
       * Every conflicting package root, in canonical order.
       */
      packages: string[];
      kind: 'duplicate_identity';
    }
  | {
      /**
       * The contested logical Skill identity.
       */
      name: string;
      /**
       * One Skill source authority.
       *
       * A valid Workspace definition takes precedence over a User definition.
       */
      effective_source: 'user' | 'workspace';
      /**
       * The effective package's `SKILL.md` location.
       */
      effective_location: string;
      /**
       * One Skill source authority.
       *
       * A valid Workspace definition takes precedence over a User definition.
       */
      shadowed_source: 'user' | 'workspace';
      /**
       * The shadowed package's `SKILL.md` location.
       */
      shadowed_location: string;
      kind: 'shadowed';
    };
/**
 * One Skill source authority.
 *
 * A valid Workspace definition takes precedence over a User definition.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SkillSource".
 */
export type SkillSource = 'user' | 'workspace';
/**
 * Authority governing a Workspace catalog read for a Session.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkspaceCatalogAuthority".
 */
export type WorkspaceCatalogAuthority = 'authoring' | 'client';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ExecStatus".
 */
export type ExecStatus = 'completed' | 'timedOut' | 'terminated' | 'processControlFailed';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ThreadStatus".
 */
export type ThreadStatus =
  | {
      type: 'notLoaded';
    }
  | {
      type: 'idle';
    }
  | {
      type: 'systemError';
    }
  | {
      activeFlags: ThreadActiveFlag[];
      type: 'active';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ThreadActiveFlag".
 */
export type ThreadActiveFlag = 'waitingOnApproval' | 'waitingOnUserInput';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HookSubmissionStatus".
 */
export type HookSubmissionStatus =
  | {
      status: 'checking';
    }
  | {
      status: 'authorized';
    }
  | {
      status: 'accepted';
    }
  | {
      reason: string;
      status: 'rejected';
    }
  | {
      status: 'unconsumed';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TurnInputDisposition".
 */
export type TurnInputDisposition = 'started' | 'steered';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduledWorkflowState".
 */
export type ScheduledWorkflowState =
  | {
      waiting?: string | null;
      retry_after?: string | null;
      type: 'accepted';
    }
  | {
      owner: string;
      claimed_at: string;
      effects_started: boolean;
      type: 'claimed';
    }
  | {
      outcome: ScheduledWorkflowOutcome;
      settled_at: string;
      type: 'settled';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduledWorkflowOutcome".
 */
export type ScheduledWorkflowOutcome =
  | {
      type: 'completed';
    }
  | {
      reason: string;
      type: 'failed';
    }
  | {
      type: 'cancelled';
    }
  | {
      type: 'timed_out';
    }
  | {
      reason: string;
      type: 'rejected_before_start';
    }
  | {
      reason: string;
      type: 'interrupted';
    }
  | {
      reason: string;
      type: 'outcome_unknown';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduledEffectKind".
 */
export type ScheduledEffectKind = 'tool' | 'agent' | 'model' | 'review';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduledEffectOwner".
 */
export type ScheduledEffectOwner =
  | {
      type: 'preparing';
    }
  | {
      invocation: ToolInvocationId;
      type: 'tool';
    }
  | {
      activation: SubagentId;
      type: 'agent';
    }
  | {
      call_id: AuxiliaryCallId;
      type: 'model';
    }
  | {
      type: 'review';
    };
/**
 * Caller correlation for one native invocation. Capability source is
 * independently represented by [`ToolOrigin`].
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolInvocationId".
 */
export type ToolInvocationId =
  | {
      call_id: ToolCallId;
      caller: 'agent';
    }
  | {
      node: WorkflowNodeInstance;
      /**
       * Which call of the visit: 0, then one more per retry, so each call
       * is its own invocation with its own approval and events.
       */
      retry?: number;
      caller: 'workflow';
    }
  | {
      attempt_id: AttemptId;
      parent: ToolCallOccurrenceRef;
      child_sequence: number;
      caller: 'programmatic';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduleKind".
 */
export type ScheduleKind = 'rrule';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduleTarget".
 */
export type ScheduleTarget =
  | {
      sessionId: SessionId;
      kind: 'session';
    }
  | {
      sessionId: SessionId;
      kind: 'new_once';
    }
  | {
      kind: 'new';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduleStatus".
 */
export type ScheduleStatus = 'active' | 'paused' | 'ended';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduleCommandResult".
 */
export type ScheduleCommandResult =
  | {
      receipt: ScheduleValue;
      status: 'applied';
    }
  | {
      id: ScheduleId;
      status: 'deleted';
    }
  | {
      current: ScheduleValue;
      status: 'conflict';
    }
  | {
      status: 'not_found';
    }
  | {
      reason: string;
      status: 'invalid';
    };
/**
 * Terminal outcome of one auxiliary Call.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliaryCallOutcome".
 */
export type AuxiliaryCallOutcome = 'completed' | 'failed' | 'cancelled';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ResultAvailability".
 */
export type ResultAvailability = 'pending' | 'retained' | 'expired' | 'discarded' | 'unavailable';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ConsumerResult".
 */
export type ConsumerResult =
  | {
      label: string;
      kind: 'classification';
    }
  | {
      text: string;
      kind: 'btw';
    }
  | {
      text: string;
      page: number;
      pages: number;
      kind: 'btw_page';
    }
  | {
      reason: ConsumerFailure;
      kind: 'rejected';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ConsumerFailure".
 */
export type ConsumerFailure =
  | 'invalid_output'
  | 'refused'
  | 'output_too_large'
  | 'input_too_large'
  | 'execution_failed'
  | 'cancelled'
  | 'unavailable';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliarySubmissionLookup".
 */
export type AuxiliarySubmissionLookup =
  | {
      receipt: AuxiliarySubmissionReceipt;
      state: 'known';
    }
  | {
      scope: AuxiliaryAttribution;
      call_id?: AuxiliaryCallId | null;
      state: 'pending';
    }
  | {
      scope: AuxiliaryAttribution;
      state: 'confirmed_not_admitted';
    }
  | {
      state: 'unresolved';
    };
/**
 * Typed pending mutation disposition; uncertainty requires authoritative reread.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PendingMutationOutcome".
 */
export type PendingMutationOutcome =
  | {
      status: 'durability_uncertain';
    }
  | {
      read_cut: ConversationReadCut1;
      status: 'applied';
    }
  | {
      status: 'not_pending';
    }
  | {
      status: 'conflict';
    }
  | {
      status: 'invalid_item';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "UploadOutcome".
 */
export type UploadOutcome =
  | {
      state: 'absent';
    }
  | {
      state: 'unresolved';
    }
  | {
      state: 'failed';
    }
  | {
      files: UploadedFile[];
      state: 'ready';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ServerLifecycle".
 */
export type ServerLifecycle = 'Accepting' | 'Draining' | 'Terminated';
/**
 * Residency only; execution and interaction state remain runtime-owned.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ResidencyState".
 */
export type ResidencyState = 'Unloaded' | 'Loading' | 'Loaded' | 'Unloading';
/**
 * Immutable historical context content, independent of canonical message identity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CheckpointId".
 */
export type CheckpointId = string;
/**
 * Inclusive source Journal position, never an activation or Ledger position.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "JournalFrontier".
 */
export type JournalFrontier = string;
/**
 * Immutable destination bootstrap installation, distinct from source activations.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "LineageInstallationId".
 */
export type LineageInstallationId = string;
/**
 * The original bounded reader that owns one deferred Trace field.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceFieldSource".
 */
export type TraceFieldSource =
  | {
      field: TraceFieldKind;
      domain: string;
      item_offset: number;
      path: string[];
      encoded_bytes: string;
      type: 'value';
    }
  | {
      field: TraceFieldKind;
      binding: ContentBinding;
      type: 'content';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceFieldKind".
 */
export type TraceFieldKind =
  | 'hook_input'
  | 'hook_outcome'
  | 'hook_stdout'
  | 'hook_stderr'
  | 'hook_mcp_arguments'
  | 'hook_mcp_reply'
  | 'request_id'
  | 'provisional_message_id'
  | 'provenance'
  | 'model'
  | 'step_id'
  | 'call_id'
  | 'tool_id'
  | 'name'
  | 'arguments'
  | 'definition'
  | 'native_id'
  | 'message_id'
  | 'result'
  | 'failure';
/**
 * Immutable original field selection; caller source cut supplies read authority.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AttemptIdentitySource".
 */
export type AttemptIdentitySource =
  | {
      field: JournalFieldRef;
      domain: string;
      type: 'journal';
    }
  | {
      kind: InheritedAttemptIdentityKind;
      ordinal: number;
      domain: string;
      encoded_bytes: number;
      type: 'inherited';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InheritedAttemptIdentityKind".
 */
export type InheritedAttemptIdentityKind = 'turn' | 'response';
/**
 * The closed lifecycle vocabulary.
 *
 * `Incomplete` is the truthful answer whenever no terminal fact exists and
 * no current runtime projection positively proves activity. It is never
 * upgraded by the absence of evidence.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceState".
 */
export type TraceState =
  | 'incomplete'
  | 'running'
  | 'pending'
  | 'cancelling'
  | 'settling'
  | 'waiting'
  | 'completed'
  | 'failed'
  | 'cancelled'
  | 'skipped'
  | 'timed_out'
  | 'limited'
  | 'denied'
  | 'outcome_unknown'
  | 'interrupted';
/**
 * Error classes the runtime distinguishes for retry/termination decisions.
 * Provider SDK error structs never cross this boundary.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelErrorKind".
 */
export type ModelErrorKind =
  | 'invalid_request'
  | 'authentication'
  | 'rate_limit'
  | 'timeout'
  | 'transport'
  | 'provider_error'
  | 'context_window_exceeded'
  | 'cancelled'
  | 'unsupported'
  | 'native_format_unsupported'
  | 'structured_output_contract_violation'
  | 'malformed_tool_proposal'
  | 'generation_degenerated'
  | 'generation_budget_exceeded';
/**
 * The closed canonical Tool outcome vocabulary.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceToolOutcome".
 */
export type TraceToolOutcome =
  'success' | 'failed' | 'denied' | 'cancelled' | 'timed_out' | 'outcome_unknown';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CompactionMode".
 */
export type CompactionMode = ('blocking' | 'manual' | 'proactive') | 'overflow';
/**
 * One compaction operation, allocated before its lifecycle facts.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CompactionOperationId".
 */
export type CompactionOperationId = string;
/**
 * Generation readiness and projection commitment are distinct states.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CompactionOperationPhase".
 */
export type CompactionOperationPhase =
  | 'generating'
  | 'retrying'
  | 'ready'
  | 'foreground_waiting'
  | 'committed'
  | 'failed'
  | 'cancelled'
  | 'superseded'
  | 'no_effect';
/**
 * One bounded pageable ledger record.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceCompactionOutcome".
 */
export type TraceCompactionOutcome =
  'committed' | 'failed' | 'cancelled' | 'skipped' | 'superseded' | 'no_effect';
/**
 * The closed record vocabulary of the ledger.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceKind".
 */
export type TraceKind =
  | (
      | 'hook'
      | 'attempt'
      | 'step'
      | 'request'
      | 'assistant'
      | 'tool'
      | 'compaction'
      | 'background'
      | 'subagent'
      | 'workflow'
      | 'interaction'
    )
  | 'user'
  | 'context'
  | 'configuration';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "NativeContextContributor".
 */
export type NativeContextContributor =
  | 'hook_continuation'
  | 'goal_status'
  | 'workspace_instructions'
  | 'skill_guidance'
  | 'agent_status'
  | 'core_system_identity'
  | 'agent_profile'
  | 'runtime_tool_observation'
  | 'permission_reminder';
/**
 * The stable logical key of one certified extension.
 *
 * Package/content attestation is intentionally not part of this type.  A
 * package may be upgraded while preserving its logical ordering identity;
 * the assembly generation records the attestation separately.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CertifiedExtensionIdentity".
 */
export type CertifiedExtensionIdentity = string;
/**
 * The closed presentation family of one admitted model-visible context fact.
 *
 * This is a presentation vocabulary, not the internal `ContextKind` payload:
 * a complete `GoalSnapshot` or Agent Status generation metadata never enters
 * a pageable summary through it.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceContextKind".
 */
export type TraceContextKind =
  | 'hook_continuation'
  | 'native_environment'
  | 'goal_status'
  | 'runtime_tool_observation'
  | 'extension_environment'
  | 'agent_status';
/**
 * The identity of one catalog provider.
 *
 * A provider identity is an opaque local name. It never implies an
 * endpoint, a protocol, a credential store, or a vendor.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ProviderId".
 */
export type ProviderId = string;
/**
 * How one actual request's frozen System Prompt relates to its predecessor.
 *
 * The relationship is request-relative and resolved from native durable
 * authority, never from the records a client happens to have loaded. A page
 * that begins in the middle of history therefore reports exactly what a page
 * containing the predecessor would.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceSystemPromptState".
 */
export type TraceSystemPromptState = 'initial' | 'changed' | 'unchanged' | 'previous_unavailable';
/**
 * The exact shared predecessor of the prompt and Tool catalog comparison.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceRequestPredecessor".
 */
export type TraceRequestPredecessor =
  | {
      availability: 'not_applicable';
    }
  | {
      request_id?: RequestId | null;
      request_id_source?: TraceFieldSource | null;
      availability: 'unavailable';
    }
  | {
      request_id?: RequestId | null;
      request_id_source?: TraceFieldSource | null;
      availability: 'available';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceRequestInputRelation".
 */
export type TraceRequestInputRelation =
  | {
      action: 'reuse';
    }
  | {
      start_ordinal: number;
      action: 'append';
    }
  | {
      reason: TraceIndependentInputReason;
      action: 'independent';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceIndependentInputReason".
 */
export type TraceIndependentInputReason =
  'first' | 'header_changed' | 'input_shortened' | 'unconfirmed';
/**
 * Complete frozen Tool definitions are compared before any display bounding.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceToolCatalogState".
 */
export type TraceToolCatalogState = 'initial' | 'changed' | 'unchanged' | 'previous_unavailable';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowDeadlineSource".
 */
export type WorkflowDeadlineSource = 'workflow' | 'ancestor';
/**
 * Truthful admission source. Client controls have no model `ToolCall` identity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentActivationOrigin".
 */
export type AgentActivationOrigin =
  | {
      invocation_id: ToolInvocationId;
      delivery?: AgentDelivery | null;
      kind: 'creation_tool';
    }
  | {
      invocation_id: ToolInvocationId;
      delivery?: AgentDelivery | null;
      kind: 'message_tool';
    }
  | {
      kind: 'client_control';
    }
  | {
      node_id: WorkflowNodeInstance;
      kind: 'workflow';
    };
/**
 * How the parent requested the report for one activation.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ReportMode".
 */
export type ReportMode = 'inbox' | 'wait' | 'once';
/**
 * Why the Session's configuration changed.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ConfigurationChangeReason".
 */
export type ConfigurationChangeReason = 'source' | 'model_selection' | 'reallocation';
/**
 * One configuration domain a commit changed.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ConfigurationDomain".
 */
export type ConfigurationDomain =
  'instructions' | 'tools' | 'skills' | 'model' | 'execution_policy';
/**
 * The cursor domain of durable transcript paging.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientTranscriptCursor".
 */
export type RuntimeClientTranscriptCursor = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AbortedDraftProvenance".
 */
export type AbortedDraftProvenance =
  'superseded' | 'failed' | 'user_cancelled' | 'interrupted' | 'cancelled';
/**
 * The recovery budget that authorized a new primary model request.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelRetryRecovery".
 */
export type ModelRetryRecovery =
  'transient_backoff' | 'context_overflow_compact' | 'corrective_generation';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelRetryState".
 */
export type ModelRetryState = 'scheduled' | 'started' | 'closed';
/**
 * Why a native producer submitted an input, independent of the receiver's lane.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ProducerTrigger".
 */
export type ProducerTrigger = 'continuation' | 'actionable' | 'information' | 'scheduled_prompt';
/**
 * Identifies one durable runtime event.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EventId".
 */
export type EventId = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TurnProcessOutcome".
 */
export type TurnProcessOutcome =
  | 'running'
  | 'incomplete_at_cut'
  | 'completed'
  | 'cancelled'
  | 'failed'
  | 'timed_out'
  | 'limit_exceeded';
/**
 * Why an operation was cancelled.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CancellationReason".
 */
export type CancellationReason =
  | 'user_requested'
  | 'runtime_shutdown'
  | 'parent_cancelled'
  | 'subagent_execution_deadline_exceeded';
/**
 * The normalized client-visible failure of one attempt.
 *
 * This is the external projection of the internal [`AttemptFailure`](rustx_types::events::types::AttemptFailure): provider-specific fields
 * (such as the raw provider error code) never appear here.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientAttemptFailure".
 */
export type RuntimeClientAttemptFailure =
  | {
      /**
       * Error classes the runtime distinguishes for retry/termination decisions.
       * Provider SDK error structs never cross this boundary.
       */
      kind:
        | 'invalid_request'
        | 'authentication'
        | 'rate_limit'
        | 'timeout'
        | 'transport'
        | 'provider_error'
        | 'context_window_exceeded'
        | 'cancelled'
        | 'unsupported'
        | 'native_format_unsupported'
        | 'structured_output_contract_violation'
        | 'malformed_tool_proposal'
        | 'generation_degenerated'
        | 'generation_budget_exceeded';
      /**
       * The normalized human-readable message.
       */
      message: string;
      /**
       * The retry hint, when the provider reported one.
       */
      retry_after_ms?: string | null;
      type: 'model';
    }
  | {
      /**
       * The normalized runtime error.
       */
      error:
        | {
            /**
             * Human-readable diagnostic message.
             */
            message: string;
            type: 'internal';
          }
        | {
            /**
             * Human-readable diagnostic message.
             */
            message: string;
            type: 'invalid_state';
          }
        | {
            /**
             * Human-readable diagnostic message.
             */
            message: string;
            type: 'unsupported';
          }
        | {
            type: 'missing_workflow_output';
          }
        | {
            /**
             * The consecutive malformed tool batches that ended the attempt.
             */
            batches: number;
            type: 'malformed_tool_call_limit';
          }
        | {
            /**
             * Human-readable diagnostic message.
             */
            message: string;
            type: 'durable_store';
          }
        | {
            /**
             * Human-readable diagnostic message.
             */
            message: string;
            type: 'contract_violation';
          }
        | {
            /**
             * Human-readable diagnostic message.
             */
            message: string;
            type: 'context_preparation_failed';
          }
        | {
            /**
             * Human-readable diagnostic message.
             */
            message: string;
            type: 'context_compaction_failed';
          }
        | {
            /**
             * The policy's bounded rejection reason.
             */
            reason: string;
            type: 'pre_step_rejected';
          }
        | {
            /**
             * Human-readable diagnostic message.
             */
            message: string;
            type: 'pre_step_policy_failed';
          }
        | {
            /**
             * Human-readable diagnostic message.
             */
            message: string;
            type: 'tool_result_observation_failed';
          }
        | {
            /**
             * The bounded recovery diagnostic: which durable evidence settled
             * the attempt and what remained indeterminate.
             */
            message: string;
            type: 'restart_interrupted';
          }
        | {
            /**
             * Human-readable diagnostic message.
             */
            message: string;
            type: 'deferred_context_rejected';
          };
      type: 'runtime';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TodoStatus".
 */
export type TodoStatus = 'pending' | 'in_progress' | 'completed';
/**
 * A content block inside a tool result.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolResultContent".
 */
export type ToolResultContent =
  | {
      /**
       * The text content.
       */
      text: string;
      type: 'text';
    }
  | {
      /**
       * The structured tool output value.
       */
      value: {
        [k: string]: unknown;
      };
      type: 'json';
    }
  | {
      /**
       * Identifies a durable artifact produced or referenced by the runtime.
       *
       * An artifact is identified by an opaque runtime-owned id, never by a
       * local filesystem path: paths are executor concerns and are not a
       * universal durable artifact identity.
       */
      artifact_id: string;
      /**
       * Optional display name.
       */
      name?: string | null;
      /**
       * Optional MIME type.
       */
      mime_type?: string | null;
      /**
       * Optional human-readable description.
       */
      description?: string | null;
      type: 'file';
    }
  | {
      /**
       * Identifies a durable artifact produced or referenced by the runtime.
       *
       * An artifact is identified by an opaque runtime-owned id, never by a
       * local filesystem path: paths are executor concerns and are not a
       * universal durable artifact identity.
       */
      artifact_id: string;
      /**
       * Optional short description or alt text.
       */
      alt?: string | null;
      type: 'image';
    };
/**
 * Capture-time evidence about the selected output of one operation. A path
 * is advisory and never grants filesystem access. Partial results and storage
 * failures do not change the business outcome of the operation.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ManagedOutputContinuation".
 */
export type ManagedOutputContinuation =
  | {
      /**
       * The absolute locator inside the managed tool-output root.
       */
      locator: string;
      type: 'complete';
    }
  | {
      /**
       * The absolute locator inside the managed tool-output root.
       */
      locator: string;
      /**
       * The output-storage failure diagnostic. Advisory only: it is
       * bounded whenever the continuation is rendered.
       */
      diagnostic: string;
      type: 'partial';
    }
  | {
      /**
       * The output-storage failure diagnostic. Advisory only: it is
       * bounded whenever the continuation is rendered.
       */
      diagnostic: string;
      type: 'unavailable';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "McpIconTheme".
 */
export type McpIconTheme = 'light' | 'dark';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CodeModeChildState".
 */
export type CodeModeChildState =
  | {
      type: 'prepared';
    }
  | {
      type: 'running';
    }
  | {
      status: ToolExecutionStatus;
      type: 'settled';
    }
  | {
      reason: string;
      type: 'control_failed';
    };
/**
 * Typed execution status of a tool call.
 *
 * The terminal vocabulary is explicit about **outcome certainty**: a
 * terminal status may claim only facts the owning runtime/executor can
 * prove. `Success`, `Failed`, `Denied`, `Cancelled`, and `TimedOut` are
 * confirmed terminal outcomes; `OutcomeUnknown` means an admitted call
 * crossed the external-effect frontier but rustX cannot prove its final
 * external result. An unknown outcome is never silently collapsed into
 * success, generic failure, confirmed timeout, or confirmed cancellation,
 * and every non-success status produces bounded model-facing feedback
 * through `Self::feedback_text`.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolExecutionStatus".
 */
export type ToolExecutionStatus =
  | {
      type: 'success';
    }
  | {
      /**
       * Human-readable error message.
       */
      error: string;
      type: 'failed';
    }
  | {
      /**
       * The policy or human-readable approval reason.
       */
      reason: string;
      type: 'denied';
    }
  | {
      /**
       * Why an operation was cancelled.
       */
      reason:
        | 'user_requested'
        | 'runtime_shutdown'
        | 'parent_cancelled'
        | 'subagent_execution_deadline_exceeded';
      /**
       * Whether cancellation won before executor start or while execution
       * was already in flight.
       */
      phase: 'before_start' | 'during_execution';
      type: 'cancelled';
    }
  | {
      type: 'timed_out';
    }
  | {
      /**
       * A producer-owned diagnostic describing why certainty is
       * unavailable. It is rendered into the bounded model-facing
       * projection and is never parsed to decide semantics; the typed
       * variant itself is the certainty claim.
       */
      detail: string;
      type: 'outcome_unknown';
    };
/**
 * A content block inside a `UserMessageBlock`.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "UserContentBlock".
 */
export type UserContentBlock =
  | {
      batch_id: string;
      name: string;
      type: 'uploaded_file';
    }
  | {
      /**
       * The text content.
       */
      text: string;
      type: 'text';
    }
  | {
      /**
       * The text content.
       */
      text: string;
      type: 'runtime_archive';
    }
  | {
      /**
       * Identifies a durable artifact produced or referenced by the runtime.
       *
       * An artifact is identified by an opaque runtime-owned id, never by a
       * local filesystem path: paths are executor concerns and are not a
       * universal durable artifact identity.
       */
      artifact_id: string;
      /**
       * Optional short description or alt text.
       */
      alt?: string | null;
      type: 'image';
    }
  | {
      /**
       * Identifies a durable artifact produced or referenced by the runtime.
       *
       * An artifact is identified by an opaque runtime-owned id, never by a
       * local filesystem path: paths are executor concerns and are not a
       * universal durable artifact identity.
       */
      artifact_id: string;
      /**
       * Optional display name.
       */
      name?: string | null;
      /**
       * Optional MIME type.
       */
      mime_type?: string | null;
      /**
       * Optional human-readable description.
       */
      description?: string | null;
      type: 'file';
    };
/**
 * The semantic family of one admitted model-visible context fact.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ContextKind".
 */
export type ContextKind =
  | 'hook_continuation'
  | 'native_environment'
  | {
      goal_status: GoalSnapshot;
    }
  | 'runtime_tool_observation'
  | 'extension_environment'
  | {
      agent_status: AgentStatusGenerationMetadata;
    };
/**
 * Durable lifecycle phase. An Active Goal can be disarmed by configuration.
 *
 * - `Active`: continuation requires armed pursuit and remaining budget.
 * - `Paused` / `Blocked`: continuation is not authorized.
 * - `Complete`: terminal.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "GoalPhase".
 */
export type GoalPhase = 'active' | 'paused' | 'blocked' | 'complete';
/**
 * Durable pursuit authorization. Enabling the extension cannot re-arm a Goal.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "GoalActivation".
 */
export type GoalActivation = 'armed' | 'disarmed';
/**
 * Trusted origin supplied by runtime, never by model arguments.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "GoalOrigin".
 */
export type GoalOrigin =
  | {
      message_id: MessageId;
      attempt_id: AttemptId;
      kind: 'human_attempt';
    }
  | {
      kind: 'runtime_control';
    };
/**
 * The stable identity of one code-owned Agent Status module.
 *
 * This identity belongs to the canonical message layer because an active
 * Agent Status message must carry enough durable information for a later
 * Surface scan to identify the modules it contains. It is intentionally a
 * closed enum rather than extension metadata or a generic key/value field.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentStatusModuleId".
 */
export type AgentStatusModuleId = 'time' | 'background' | 'todo' | 'code_mode';
/**
 * Independent triggers combined in one Time section.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TimeReminderReason".
 */
export type TimeReminderReason =
  'first_request' | 'after_compaction' | 'date_changed' | 'timezone_changed' | 'refresh';
/**
 * Why the current Todo list was presented.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TodoReminderReason".
 */
export type TodoReminderReason = 'restore' | 'stale' | 'cleanup';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "JobReminderReason".
 */
export type JobReminderReason = 'restore' | 'long_running' | 'quiet' | 'unchanged_progress';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "DelegatedWait".
 */
export type DelegatedWait = 'approval' | 'questionnaire' | 'review';
/**
 * A content block inside an `AssistantMessageBlock`.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AssistantContentBlock".
 */
export type AssistantContentBlock =
  | {
      /**
       * The text content.
       */
      text: string;
      type: 'text';
    }
  | (ReasoningBlock & {
      type: 'reasoning';
    })
  | (ToolCall & {
      type: 'tool_call';
    })
  | (RefusalBlock & {
      type: 'refusal';
    })
  | {
      /**
       * Identifies a durable artifact produced or referenced by the runtime.
       *
       * An artifact is identified by an opaque runtime-owned id, never by a
       * local filesystem path: paths are executor concerns and are not a
       * universal durable artifact identity.
       */
      artifact_id: string;
      /**
       * Optional short description or alt text.
       */
      alt?: string | null;
      type: 'image';
    };
/**
 * Provider-specific continuation state preserved by the runtime.
 *
 * `None` (absence) is the natural representation for protocols that carry no
 * continuation state, such as `OpenAI` Chat Completions, which resend the
 * full context instead of referencing a previous response.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ProviderContinuationState".
 */
export type ProviderContinuationState =
  | {
      openai_responses: OpenAiResponsesContinuation;
    }
  | {
      anthropic: AnthropicContinuation;
    };
/**
 * Continuation state for the `OpenAI` Responses protocol.
 *
 * The Responses protocol supports two continuation modes, and the canonical
 * boundary preserves either one without depending on a provider SDK:
 *
 * - [`OpenAiResponsesContinuation::Stored`]: stateful operation, continued
 *   by referencing the provider-stored previous response.
 * - [`OpenAiResponsesContinuation::Stateless`]: stateless operation
 *   (`store: false`, zero-data-retention), continued by preserving the
 *   previous response's output/reasoning items and passing them back on
 *   later requests. This includes opaque encrypted reasoning content.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "OpenAiResponsesContinuation".
 */
export type OpenAiResponsesContinuation =
  | {
      stored: {
        /**
         * The provider-assigned response id of the previous response to
         * continue.
         */
        previous_response_id: string;
      };
    }
  | {
      stateless: {
        /**
         * Ordered output/reasoning items from the previous response that
         * must be passed back on the next request, including opaque
         * encrypted reasoning content.
         */
        items: unknown[];
      };
    };
/**
 * The bounded set of text shapes rustX can validate deterministically.
 *
 * Only formats rustX can prove are supported. A schema asking for a format
 * outside this set is refused by its producer rather than accepted and then
 * silently unvalidated.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TextFormat".
 */
export type TextFormat = 'date' | 'date_time' | 'uri' | 'email';
/**
 * Canonical finite binary64 bits: lowercase hex, positive zero only; no NaN or infinity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "FiniteNumber".
 */
export type FiniteNumber = string;
export type ExactInteger = '0' | string;
export type ExactInteger1 = string;
/**
 * The generic liveness deadline that fired for one started execution.
 *
 * The kind is observational evidence: it records *which* intent fired, not
 * the settlement outcome. The canonical outcome is selected from the
 * executor's settlement evidence at the terminal result.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolDeadlineKind".
 */
export type ToolDeadlineKind = 'hard' | 'idle';
/**
 * The stable native Job vocabulary shared by direct and programmatic tools.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "JobStatus".
 */
export type JobStatus =
  | 'starting'
  | 'running'
  | 'stopping'
  | 'settling'
  | 'completed'
  | 'failed'
  | 'denied'
  | 'cancelled'
  | 'timed_out'
  | 'outcome_unknown';
/**
 * Stop receipts are issued only after physical settlement and durable publication.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "JobKillOutcome".
 */
export type JobKillOutcome = 'stopped' | 'already_finished';
/**
 * The public lifecycle of one background execution.
 *
 * Terminal states are absorbing. The allowed public transitions are:
 *
 * ```text
 * Starting  → Running
 * Starting  → Cancelling
 * Starting  → Succeeded / Failed / Denied / Cancelled / TimedOut / OutcomeUnknown
 * Running   → Cancelling
 * Running   → Succeeded / Failed / Denied / Cancelled / TimedOut / OutcomeUnknown
 * Starting / Running / Cancelling → PublishingTerminal
 * Cancelling → Succeeded / Failed / Denied / Cancelled / TimedOut / OutcomeUnknown
 * PublishingTerminal → Succeeded / Failed / Denied / Cancelled / TimedOut / OutcomeUnknown
 * ```
 *
 * The terminal vocabulary claims only facts the executor proved: `Failed`
 * is a *known* failure, `Denied` is policy/approval refusal (not `Failed`),
 * `TimedOut` is a proven deadline settlement, and
 * `OutcomeUnknown` means the executor could not prove the external outcome
 * at all. A terminal lifecycle never claims a stronger external outcome
 * than the canonical `ToolExecutionStatus` of the stored result proves —
 * in particular an unknown outcome is never labelled `Failed`, and a
 * cancellation request that could not be confirmed physically never
 * becomes `Cancelled`.
 *
 * [`BackgroundLifecycle::PublishingTerminal`] is the honest non-terminal
 * state in which the executor has returned its terminal candidate and the
 * registry now owns durable terminal publication; it is never `Running`:
 * the executor has returned and the runner now owns the durable settlement
 * continuation, retaining the settlement candidate until publication
 * reaches a terminal outcome. An internal unpublished prepared
 * state implements dispatch atomicity but never leaks as an accepted
 * execution.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BackgroundLifecycle".
 */
export type BackgroundLifecycle =
  | 'starting'
  | 'running'
  | 'cancelling'
  | 'publishing_terminal'
  | 'succeeded'
  | 'failed'
  | 'denied'
  | 'cancelled'
  | 'timed_out'
  | 'outcome_unknown';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentObservation".
 */
export type AgentObservation =
  | {
      agent_id: AgentId;
      conversation_id: ConversationId;
      activation_id: SubagentId;
      source: ObservationSource;
      cursor?: AgentObservationCursor | null;
      checkpoint: RuntimeClientCheckpoint;
      type: 'checkpoint';
    }
  | {
      after: AgentObservationCursor;
      cursor: AgentObservationCursor;
      events: RuntimeClientProtocolEvent[];
      type: 'events';
    }
  | {
      agent_id: AgentId;
      conversation_id: ConversationId;
      activation_id: SubagentId;
      source: ObservationSource;
      reason: string;
      type: 'resync_required';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ObservationSource".
 */
export type ObservationSource = 'live' | 'durable_only';
/**
 * Which native evidence is available for the canonical settings sections.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SettingsEvidence".
 */
export type SettingsEvidence = ('live_session' | 'frozen_child') | 'historical_partial';
/**
 * Identifies one immutable process-local runtime resource generation.
 *
 * This is deliberately separate from `ContextGeneration` (one context
 * assembly provenance set) and `CapabilityRevision` (one executable
 * capability set). A resource-only change may advance this revision while
 * retaining an identical capability revision.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeResourceRevision".
 */
export type RuntimeResourceRevision = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowState".
 */
export type WorkflowState =
  | {
      type: 'pending';
    }
  | {
      type: 'running';
    }
  | {
      reason: WorkflowWait;
      type: 'waiting';
    }
  | {
      type: 'draining';
    }
  | {
      outcome: WorkflowExecutionOutcome;
      type: 'settled';
    };
/**
 * What a node is currently waiting for.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowWait".
 */
export type WorkflowWait =
  'tool' | 'agent' | 'model' | 'capacity' | 'questionnaire' | 'approval' | 'review' | 'settlement';
/**
 * Bounded block/node observation; live state stays in the executor.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowExecutionOutcome".
 */
export type WorkflowExecutionOutcome =
  'completed' | 'failed' | 'cancelled' | 'denied' | 'timed_out' | 'outcome_unknown';
/**
 * The fixed Workflow node kinds.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowNodeKind".
 */
export type WorkflowNodeKind =
  | 'read_content'
  | 'template'
  | 'list'
  | 'aggregate'
  | 'classifier'
  | 'block'
  | 'agent'
  | 'model'
  | 'tool'
  | 'branch'
  | 'start'
  | 'review'
  | 'loop'
  | 'iteration'
  | 'loop_end'
  | 'assigner'
  | 'return';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BashDeadlineSource".
 */
export type BashDeadlineSource = 'command' | 'host' | 'ancestor';
/**
 * Why a Loop finished, as Dify's `completed_reason`.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowLoopExit".
 */
export type WorkflowLoopExit = 'loop_break' | 'loop_completed';
/**
 * The canonical conversation message.
 *
 * The `role` discriminator is stable: `user`, `assistant`, `tool`.
 * No additional top-level role exists.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "MessageBlock".
 */
export type MessageBlock =
  | (UserMessageBlock & {
      role: 'user';
    })
  | (AssistantMessageBlock & {
      role: 'assistant';
    })
  | (ToolMessageBlock & {
      role: 'tool';
    });
/**
 * One ordered block of an in-flight Assistant message.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InFlightBlock".
 */
export type InFlightBlock =
  | {
      /**
       * A stable index identifying one content block within the ordered content
       * list of the canonical message being assembled.
       *
       * Streaming facts (text deltas, reasoning deltas, provider continuation
       * state, tool-call content) reference the block they belong to by this
       * index, so interleaved and multiple blocks remain unambiguous without
       * exposing any provider-specific block id type.
       */
      block_index: number;
      /**
       * The accumulated text.
       */
      text: string;
      type: 'text';
    }
  | {
      /**
       * A stable index identifying one content block within the ordered content
       * list of the canonical message being assembled.
       *
       * Streaming facts (text deltas, reasoning deltas, provider continuation
       * state, tool-call content) reference the block they belong to by this
       * index, so interleaved and multiple blocks remain unambiguous without
       * exposing any provider-specific block id type.
       */
      block_index: number;
      /**
       * The accumulated reasoning text.
       */
      text: string;
      type: 'reasoning';
    }
  | {
      /**
       * A stable index identifying one content block within the ordered content
       * list of the canonical message being assembled.
       *
       * Streaming facts (text deltas, reasoning deltas, provider continuation
       * state, tool-call content) reference the block they belong to by this
       * index, so interleaved and multiple blocks remain unambiguous without
       * exposing any provider-specific block id type.
       */
      block_index: number;
      /**
       * The accumulated refusal text.
       */
      text: string;
      type: 'refusal';
    }
  | {
      /**
       * A stable index identifying one content block within the ordered content
       * list of the canonical message being assembled.
       *
       * Streaming facts (text deltas, reasoning deltas, provider continuation
       * state, tool-call content) reference the block they belong to by this
       * index, so interleaved and multiple blocks remain unambiguous without
       * exposing any provider-specific block id type.
       */
      block_index: number;
      /**
       * The tool-call identity.
       */
      call_id?: ToolCallId | null;
      metadata_ref?: ContentRef | null;
      /**
       * The canonical tool identity.
       */
      tool_id?: ToolId | null;
      /**
       * The model-facing tool name.
       */
      name: string;
      /**
       * The accumulated JSON argument fragments.
       */
      arguments: string;
      type: 'tool_call';
    };
/**
 * Presentation metadata for the root interaction surface.
 *
 * This is projection data only. It grants no authority to the root router,
 * and it is never copied into either conversation's canonical history.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InteractionSource".
 */
export type InteractionSource =
  | {
      type: 'primary';
    }
  | {
      /**
       * Identifies one finite activation owned by an Agent, or one finite
       * Workflow child execution.
       *
       * Repeated native Agent activations have distinct `SubagentId`s while
       * retaining the same durable `AgentId`. This is not an OS pid: process
       * identity or PID reuse can never establish durable ownership or proof
       * of physical settlement.
       */
      subagent_id: string;
      /**
       * The child conversation that owns the interaction.
       */
      child_conversation_id: string;
      /**
       * The canonical typed name of one admitted subagent definition.
       *
       * The keyspace is deliberately narrow: lowercase ASCII letters, digits,
       * `-`, and `_`, starting with a letter. A name is the model-facing routing
       * token, the durable ownership identity, and the Runtime Client projection
       * identity, so an ambiguous or shell-shaped spelling is rejected at the
       * configuration boundary rather than normalized later.
       */
      agent_name: string;
      type: 'subagent';
    };
/**
 * Identifies one process-owned native human interaction.
 *
 * Interaction identities are derived from the conversation runtime's
 * non-reused [`AttemptId`] domain plus an ordinal owned by the
 * interaction coordinator.  They are deliberately not allocated from
 * a process-local counter alone: a response retained by a client from a
 * crashed process can therefore never name a different interaction in a
 * restarted runtime.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InteractionId".
 */
export type InteractionId = string;
/**
 * One truthful native interaction owner. Scheduled work has no model turn.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InteractionExecution".
 */
export type InteractionExecution =
  | {
      attempt_id: AttemptId;
      turn: number;
      type: 'attempt';
    }
  | {
      run: WorkflowRunId;
      type: 'scheduled';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientInteractionKind".
 */
export type RuntimeClientInteractionKind = 'approval' | 'questionnaire' | 'review';
/**
 * The resolved execution ownership of one canonical invocation.
 *
 * The runtime resolves ownership before dispatch from the tool's declared
 * policy or the native Bash background argument.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolInvocationMode".
 */
export type ToolInvocationMode = 'foreground' | 'background';
/**
 * The public lifecycle vocabulary of one subagent snapshot.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SubagentState".
 */
export type SubagentState =
  | 'stopping'
  | 'running'
  | 'cancelling'
  | 'publishing_terminal'
  | 'succeeded'
  | 'failed'
  | 'timed_out'
  | 'limit_exceeded'
  | 'cancelled'
  | 'interrupted';
/**
 * One structured Agent Status section of the external view.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientStatusSection".
 */
export type RuntimeClientStatusSection =
  | {
      reasons: TimeReminderReason[];
      /**
       * The runtime clock value sampled at composition time.
       */
      current_time: string;
      /**
       * The Time status timezone, when configured.
       */
      timezone?: string | null;
      type: 'temporal';
    }
  | {
      /**
       * The active background executions in allocation order.
       */
      executions: RuntimeClientStatusBackgroundExecution[];
      evidence: WorkEvidence;
      /**
       * Active executions omitted by the module-local bound.
       */
      omitted_count: number;
      type: 'background_executions';
    }
  | {
      changes: CodeModeChange[];
      type: 'code_mode';
    }
  | {
      reason: TodoReminderReason;
      /**
       * The first committed in-progress task, when any.
       */
      current?: TodoTask | null;
      /**
       * Remaining committed active tasks in creation order.
       */
      tasks?: TodoTask[];
      /**
       * Number of committed active tasks.
       */
      active_count: number;
      /**
       * Number of committed completed tasks.
       */
      completed_count: number;
      /**
       * Number of active tasks omitted from the bounded view.
       */
      omitted_count: number;
      type: 'todo';
    };
/**
 * One model-visible edit to the bounded Code Mode directory.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CodeModeChange".
 */
export type CodeModeChange =
  | {
      name: string;
      kind: 'withdrawn_direct';
    }
  | {
      name: string;
      kind: 'restored_direct';
    }
  | {
      name: string;
      kind: 'pending_direct';
    }
  | {
      name: string;
      kind: 'cancelled_direct';
    }
  | {
      reader?: SkillReadTool | null;
      kind: 'skill_reader';
    }
  | {
      entry: SkillCatalogEntry;
      kind: 'available_skill';
    }
  | {
      name: string;
      kind: 'removed_skill';
    }
  | {
      name: string;
      summary: string;
      contract?: string | null;
      kind: 'added_namespace';
    }
  | {
      name: string;
      summary: string;
      contract?: string | null;
      kind: 'updated_namespace';
    }
  | {
      name: string;
      kind: 'removed_namespace';
    }
  | {
      name: string;
      kind: 'added_tool';
    }
  | {
      name: string;
      kind: 'removed_tool';
    }
  | {
      omitted: boolean;
      kind: 'omitted';
    };
/**
 * How to find a reader for Skill instructions.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SkillReadTool".
 */
export type SkillReadTool = 'read' | 'bash' | 'discovery';
/**
 * Model-visible role of one projected source occurrence.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliarySourceRole".
 */
export type AuxiliarySourceRole = 'user' | 'assistant' | 'tool';
/**
 * Exact lowercase SHA-256 fingerprint of frozen semantic execution metadata.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliaryFingerprint".
 */
export type AuxiliaryFingerprint = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ResourceFamily".
 */
export type ResourceFamily = 'agent' | 'workflow' | 'managed_python' | 'mcp' | 'skill';
/**
 * What one resource diagnostic belongs to.
 *
 * Attribution is a native fact, decided where the identity is known: the
 * catalog entry keyed by that identity. It is never derived from a field path
 * or from a source file several identities share, so a client never has to
 * guess which resource a diagnostic is about.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ResourceDiagnosticSubject".
 */
export type ResourceDiagnosticSubject =
  | {
      family: ResourceFamily;
      name: string;
      kind: 'resource';
    }
  | {
      family: ResourceFamily;
      kind: 'collection';
    };
/**
 * Native shell authority for one resolved Agent, independent of invocation mode.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TerminalPolicy".
 */
export type TerminalPolicy = 'off' | 'foreground' | 'background';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentIdentity".
 */
export type AgentIdentity =
  | {
      kind: 'main';
    }
  | {
      kind: 'named';
      name: SubagentName;
    };
/**
 * Where a tool comes from.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolOrigin".
 */
export type ToolOrigin =
  | {
      host: {
        namespace?: string | null;
        name: string;
      };
    }
  | 'builtin'
  | {
      mcp: {
        server_id: McpServerId;
        /**
         * Workspace origin for a workspace-authored MCP definition.
         */
        source?: string | null;
        /**
         * Frozen behavior hints from the selected tool declaration.
         */
        annotations?: McpToolAnnotations | null;
        /**
         * The Agent Plugins package that generated this registration.
         *
         * A plugin registration deliberately keeps three identities apart:
         * the plugin-qualified `server_id`, the model-visible exposed name in
         * [`ToolDefinition::name`], and the original raw server/tool names the
         * MCP peer actually routes and authorizes. This field carries the last
         * two, so no consumer ever has to parse an exposed alias.
         */
        plugin?: PluginToolOrigin | null;
      };
    }
  | {
      managed_python: {
        package: string;
      };
    };
/**
 * Global projection is applied after composing the principal's dependencies.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CodeMode".
 */
export type CodeMode = 'direct' | 'hybrid' | 'code_only';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceExposure".
 */
export type SourceExposure = 'disabled' | 'direct' | 'code_mode';
/**
 * Source-wide authority or an exact set of original tool names.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceToolSelection".
 */
export type SourceToolSelection = AllTools | string[];
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AllTools".
 */
export type AllTools = 'all';
/**
 * Native ownership and route decisions are frozen together. An unavailable route
 * remains inspectable without authorizing discovery or invocation.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolOwner".
 */
export type ToolOwner =
  | 'builtin'
  | 'todo'
  | 'goal'
  | 'scheduler'
  | 'jobs'
  | 'agents'
  | 'mcp_resources'
  | 'source'
  | 'hosted'
  | 'workflow'
  | 'code_mode';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RouteStatus".
 */
export type RouteStatus =
  | 'allowed'
  | 'disabled'
  | 'out_of_scope'
  | 'missing_dependency'
  | 'code_mode_off'
  | 'hidden_by_only'
  | 'script_only'
  | 'unresolved'
  | 'pending'
  | 'unmatched_override'
  | 'wrapper_recursion';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ExposureOrigin".
 */
export type ExposureOrigin = 'configured' | 'inherited' | 'automatic' | 'owner';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PermissionOrigin".
 */
export type PermissionOrigin =
  | 'mode_default'
  | 'source'
  | 'exact_tool'
  | 'workflow'
  | 'workflow_node'
  | 'profile'
  | 'registration';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceDemand".
 */
export type SourceDemand = 'none' | 'lazy' | 'prepare';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "NativeExtension".
 */
export type NativeExtension = 'agent_status' | 'todo' | 'goal' | 'scheduler';
/**
 * Typed native facts retained with the generation, never emitted per model turn.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentProfileDiagnostic".
 */
export type AgentProfileDiagnostic =
  | {
      kind: 'host_tool_suppressed';
      detail: {
        id: ToolId;
        name: string;
        source?: ToolSourceId | null;
      };
    }
  | {
      kind: 'tool';
      detail: ToolSelectionError;
    }
  | {
      kind: 'skill_unavailable';
      detail: {
        name: string;
      };
    }
  | {
      kind: 'agent_unavailable';
      detail: {
        name: SubagentName;
      };
    }
  | {
      kind: 'scope_unsupported';
      detail: {
        capability: ScopeCapability;
      };
    };
/**
 * A configured MCP source or a canonical Managed Python package.
 * Namespace parsing happens only at the authoring boundary; runtime dispatch
 * matches these variants, never display strings.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolSourceId".
 */
export type ToolSourceId = string;
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolSelectionError".
 */
export type ToolSelectionError =
  | {
      selector: string;
      source: ToolSourceId;
      reason: SourceResolutionFailure;
      kind: 'source_unavailable';
    }
  | {
      source: ToolSourceId;
      name: string;
      kind: 'exact_tool_absent';
    }
  | {
      selector: string;
      kind: 'unknown_capability';
    };
/**
 * Typed facts for admission owners; they choose their own failure policy.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceResolutionFailure".
 */
export type SourceResolutionFailure =
  | {
      kind: 'undefined';
    }
  | {
      kind: 'unprepared';
    }
  | {
      kind: 'unavailable';
      detail: {};
    };
/**
 * Closed scope-ineligible capability identities, requiring no string parsing.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScopeCapability".
 */
export type ScopeCapability =
  | {
      kind: 'goal';
    }
  | {
      kind: 'scheduler';
    }
  | {
      kind: 'builtin_tool';
      identity: ToolId;
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowInspection".
 */
export type WorkflowInspection =
  | {
      status: 'enabled';
    }
  | {
      status: 'unprepared';
      diagnostics: WorkflowAdmissionDiagnostic[];
    }
  | {
      status: 'disabled';
      diagnostics: WorkflowAdmissionDiagnostic[];
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowDependencyFailure".
 */
export type WorkflowDependencyFailure =
  | {
      kind: 'not_admitted';
    }
  | {
      kind: 'session_grant_required';
    }
  | {
      kind: 'model';
      detail: {
        reason: string;
      };
    }
  | {
      kind: 'materialization';
      detail: {};
    }
  | {
      kind: 'agent';
      detail: AgentProfileDiagnostic;
    }
  | {
      kind: 'tool';
      detail: ToolSelectionError;
    }
  | {
      kind: 'ineligible_tool';
      detail: ExactToolSelector;
    };
/**
 * One exact executable identity, used by Workflow Tool leaves and allowlists.
 * Source-wide Agent capability selection cannot be authored in this type.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ExactToolSelector".
 */
export type ExactToolSelector =
  | {
      name: string;
      origin: 'builtin';
    }
  | {
      source_id: ToolSourceId;
      name: string;
      origin: 'source';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceInspection".
 */
export type SourceInspection =
  | {
      status: 'unprepared';
    }
  | {
      status: 'ready';
    }
  | {
      status: 'unavailable';
    };
/**
 * The redacted client-facing projection of the shared auxiliary policy.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliaryModelView".
 */
export type AuxiliaryModelView =
  | {
      effective: ModelInvocationView1;
      mode: 'session';
    }
  | {
      effective: ModelInvocationView2;
      mode: 'explicit';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientGoalOrigin".
 */
export type RuntimeClientGoalOrigin =
  | {
      message_id?: MessageId | null;
      attempt_id?: AttemptId | null;
      kind: 'human_attempt';
    }
  | {
      kind: 'runtime_control';
    };
/**
 * One externally visible Runtime Client observation.
 *
 * The stable `type` discriminator is the protocol contract; unknown
 * fields are rejected.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientEvent".
 */
export type RuntimeClientEvent =
  | {
      events: RuntimeClientEvent[];
      metadata: ProjectionMetadata;
      type: 'projection_transition';
    }
  | {
      events: RuntimeClientEvent[];
      metadata: MetadataDelta;
      type: 'projection_delta';
    }
  | {
      projection_head?: RuntimeClientProjectionHeadView | null;
      transcript: TranscriptDelta;
      trace?: TracePage | null;
      occupancy?: RuntimeClientContextOccupancy | null;
      todos?: TodoSnapshot | null;
      type: 'read_domains_patched';
    }
  | {
      attempt_id?: AttemptId | null;
      descriptor: RuntimeClientMessageDescriptor;
      head: ListDelta6;
      transcript_cursor?: RuntimeClientTranscriptCursor | null;
      evicted_message_id?: MessageId | null;
      type: 'message_descriptor_patched';
    }
  | {
      transition: string;
      checkpoint: CheckpointDelta;
      type: 'checkpoint_patched';
    }
  | {
      transition: string;
      checkpoint: RuntimeClientCheckpoint;
      type: 'checkpoint_advanced';
    }
  | {
      position: number;
      attempt_id: AttemptId;
      message_id: MessageId;
      block_index: ContentBlockIndex;
      kind: string;
      base_length: string;
      end_length: string;
      content_revision: string;
      inline_delta?: string | null;
      content_ref: ContentRef;
      type: 'block_content_advanced';
    }
  | {
      projection_head?: RuntimeClientProjectionHeadView | null;
      transcript: RuntimeClientTranscriptPage;
      /**
       * A supplied native Trace head replaces the loaded cache. None leaves
       * its issued cut/pins intact; native facts advertise independent Trace reads.
       */
      trace?: TracePage | null;
      occupancy?: RuntimeClientContextOccupancy | null;
      todos?: TodoSnapshot | null;
      type: 'read_domains_updated';
    }
  | {
      type: 'trace_changed';
    }
  | {
      view: RuntimeClientGoalView;
      type: 'goal_changed';
    }
  | {
      workflows: WorkflowSnapshot1;
      type: 'workflows_updated';
    }
  | {
      /**
       * Identifies one attempt to execute an agent manifest.
       */
      attempt_id: string;
      /**
       * The immutable model snapshot the attempt froze at admission.
       */
      model?: AttemptModelView | null;
      /**
       * Native frozen admission evidence, absent when unavailable.
       */
      execution_settings?: AdmittedSettings | null;
      type: 'attempt_started';
    }
  | {
      /**
       * Identifies one attempt to execute an agent manifest.
       */
      attempt_id: string;
      /**
       * The platform-level settlement.
       */
      outcome:
        | {
            /**
             * The normalized finish reason.
             */
            finish_reason:
              | {
                  type: 'stop';
                }
              | {
                  type: 'tool_calls';
                }
              | {
                  type: 'length';
                }
              | {
                  type: 'content_filter';
                }
              | {
                  type: 'refusal';
                }
              | {
                  /**
                   * The original provider reason, preserved for diagnostics.
                   */
                  reason: string;
                  type: 'other';
                };
            /**
             * The original reason exceeds its finite inline preview.
             */
            finish_reason_deferred?: boolean;
            /**
             * Exact allowlisted reason bytes at the published native cut.
             */
            finish_reason_source?: JournalFieldRef | null;
            type: 'completed';
          }
        | {
            /**
             * Why an operation was cancelled.
             */
            reason:
              | 'user_requested'
              | 'runtime_shutdown'
              | 'parent_cancelled'
              | 'subagent_execution_deadline_exceeded';
            type: 'cancelled';
          }
        | {
            type: 'timed_out';
          }
        | {
            /**
             * Which limit was exceeded.
             */
            limit: 'max_turns' | 'max_tool_calls' | 'max_runtime_seconds';
            type: 'limit_exceeded';
          }
        | {
            /**
             * The normalized client-visible failure of one attempt.
             *
             * This is the external projection of the internal [`AttemptFailure`](rustx_types::events::types::AttemptFailure): provider-specific fields
             * (such as the raw provider error code) never appear here.
             */
            error:
              | {
                  /**
                   * Error classes the runtime distinguishes for retry/termination decisions.
                   * Provider SDK error structs never cross this boundary.
                   */
                  kind:
                    | 'invalid_request'
                    | 'authentication'
                    | 'rate_limit'
                    | 'timeout'
                    | 'transport'
                    | 'provider_error'
                    | 'context_window_exceeded'
                    | 'cancelled'
                    | 'unsupported'
                    | 'native_format_unsupported'
                    | 'structured_output_contract_violation'
                    | 'malformed_tool_proposal'
                    | 'generation_degenerated'
                    | 'generation_budget_exceeded';
                  /**
                   * The normalized human-readable message.
                   */
                  message: string;
                  /**
                   * The retry hint, when the provider reported one.
                   */
                  retry_after_ms?: string | null;
                  type: 'model';
                }
              | {
                  /**
                   * The normalized runtime error.
                   */
                  error:
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'internal';
                      }
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'invalid_state';
                      }
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'unsupported';
                      }
                    | {
                        type: 'missing_workflow_output';
                      }
                    | {
                        /**
                         * The consecutive malformed tool batches that ended the attempt.
                         */
                        batches: number;
                        type: 'malformed_tool_call_limit';
                      }
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'durable_store';
                      }
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'contract_violation';
                      }
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'context_preparation_failed';
                      }
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'context_compaction_failed';
                      }
                    | {
                        /**
                         * The policy's bounded rejection reason.
                         */
                        reason: string;
                        type: 'pre_step_rejected';
                      }
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'pre_step_policy_failed';
                      }
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'tool_result_observation_failed';
                      }
                    | {
                        /**
                         * The bounded recovery diagnostic: which durable evidence settled
                         * the attempt and what remained indeterminate.
                         */
                        message: string;
                        type: 'restart_interrupted';
                      }
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'deferred_context_rejected';
                      };
                  type: 'runtime';
                };
            /**
             * The normalized diagnostic exceeds its finite inline preview.
             */
            error_deferred?: boolean;
            /**
             * Normalized diagnostic source; never a raw provider error.
             */
            error_source?: JournalFieldRef | null;
            type: 'failed';
          };
      type: 'attempt_settled';
    }
  | {
      /**
       * Identifies one attempt to execute an agent manifest.
       */
      attempt_id: string;
      /**
       * The exact folded number of completed turns.
       */
      turn: number;
      type: 'attempt_turn_updated';
    }
  | {
      /**
       * Identifies one attempt to execute an agent manifest.
       */
      attempt_id: string;
      usage: ModelUsage1;
      type: 'attempt_usage_updated';
    }
  | {
      owner: string;
      cut: ObservationCollectionCut;
      head: RuntimeClientInteractionHeader[];
      type: 'pending_head_changed';
    }
  | {
      interaction: RuntimeClientInteractionHeader1;
      type: 'interaction_pending';
    }
  | {
      interaction: InteractionRef1;
      /**
       * The exact terminal rendezvous outcome.
       */
      outcome:
        | {
            kind: ToolDeadlineKind;
            type: 'deadline_expired';
          }
        | {
            /**
             * The accepted response.
             */
            response:
              | {
                  response: ReviewResponse;
                  type: 'review';
                }
              | {
                  /**
                   * The finite approval decision.  It has no tool arguments.
                   */
                  decision:
                    | {
                        type: 'allow';
                      }
                    | {
                        /**
                         * A bounded client-facing reason.
                         */
                        reason: string;
                        type: 'deny';
                      };
                  type: 'approval';
                }
              | {
                  /**
                   * A submitted answer set or explicit decline.
                   */
                  response:
                    | {
                        type: 'submitted';
                        value: QuestionnaireSubmission2;
                      }
                    | {
                        type: 'declined';
                      };
                  type: 'questionnaire';
                };
            type: 'responded';
          }
        | {
            /**
             * Why an operation was cancelled.
             */
            reason:
              | 'user_requested'
              | 'runtime_shutdown'
              | 'parent_cancelled'
              | 'subagent_execution_deadline_exceeded';
            type: 'cancelled';
          };
      type: 'interaction_settled';
    }
  | {
      interaction: InteractionRef2;
      type: 'interaction_removed';
    }
  | {
      audit: RuntimeClientTranscriptInteractionRequested;
      /**
       * The cursor domain of durable transcript paging.
       */
      transcript_cursor: string;
      type: 'interaction_audit_requested';
    }
  | {
      audit: RuntimeClientTranscriptInteractionSettled;
      /**
       * The cursor domain of durable transcript paging.
       */
      transcript_cursor: string;
      type: 'interaction_audit_settled';
    }
  | {
      item: RuntimeClientTranscriptConfigurationApplied;
      /**
       * The cursor domain of durable transcript paging.
       */
      transcript_cursor: string;
      type: 'configuration_applied';
    }
  | {
      context: RuntimeClientContextView1;
      type: 'context_compaction_operation_updated';
    }
  | {
      context: RuntimeClientContextView2;
      /**
       * The owning attempt for automatic compaction; absent for manual
       * idle maintenance.
       */
      attempt_id?: AttemptId | null;
      type: 'context_compaction_started';
    }
  | {
      context: RuntimeClientContextView1;
      attempt_id?: AttemptId | null;
      type: 'context_compaction_progressed';
    }
  | {
      context: RuntimeClientContextView1;
      attempt_id?: AttemptId | null;
      type: 'context_compaction_cancelled';
    }
  | {
      context: RuntimeClientContextView1;
      attempt_id?: AttemptId | null;
      type: 'context_compaction_skipped';
    }
  | {
      context: RuntimeClientContextView3;
      /**
       * The owning attempt for automatic compaction; absent for manual
       * idle maintenance.
       */
      attempt_id?: AttemptId | null;
      /**
       * The runtime-owned failure diagnostic.
       */
      error: string;
      type: 'context_compaction_failed';
    }
  | {
      /**
       * The owning attempt for automatic compaction; absent for manual
       * idle maintenance.
       */
      attempt_id?: AttemptId | null;
      context: RuntimeClientContextView4;
      type: 'context_compacted';
    }
  | {
      /**
       * Identifies one actual provider-neutral model request.
       *
       * A request identity is distinct from an attempt, turn, retry ordinal,
       * and Event Journal sequence. Primary requests derive the `request:`
       * namespace from immutable [`RequestIdentity`](crate::model::snapshot::RequestIdentity).
       * Auxiliary requests allocate the separate `req_` `UUIDv7` namespace with
       * [`RequestId::generate_auxiliary`]. Each physical retry is a distinct
       * request. Identity alone grants no execution permission.
       */
      request_id: string;
      /**
       * Identifies one attempt to execute an agent manifest.
       */
      attempt_id: string;
      /**
       * Identifies a committed canonical message block.
       */
      message_id: string;
      type: 'assistant_message_started';
    }
  | {
      position: number;
      foreground_position: number;
      /**
       * Identifies one attempt to execute an agent manifest.
       */
      attempt_id: string;
      /**
       * Identifies a committed canonical message block.
       */
      message_id: string;
      /**
       * A stable index identifying one content block within the ordered content
       * list of the canonical message being assembled.
       *
       * Streaming facts (text deltas, reasoning deltas, provider continuation
       * state, tool-call content) reference the block they belong to by this
       * index, so interleaved and multiple blocks remain unambiguous without
       * exposing any provider-specific block id type.
       */
      block_index: number;
      call: RuntimeClientToolCall;
      type: 'tool_call_started';
    }
  | {
      position: number;
      foreground_position: number;
      /**
       * Exact native assembled representation; clients must not reserialize JSON numbers.
       */
      arguments_json: string;
      /**
       * Identifies one attempt to execute an agent manifest.
       */
      attempt_id: string;
      /**
       * Identifies a committed canonical message block.
       */
      message_id: string;
      /**
       * A stable index identifying one content block within the ordered content
       * list of the canonical message being assembled.
       *
       * Streaming facts (text deltas, reasoning deltas, provider continuation
       * state, tool-call content) reference the block they belong to by this
       * index, so interleaved and multiple blocks remain unambiguous without
       * exposing any provider-specific block id type.
       */
      block_index: number;
      call: RuntimeClientToolCall1;
      arguments_ref?: ContentRef | null;
      type: 'tool_call_assembled';
    }
  | {
      attempt_id: AttemptId;
      message_id: MessageId;
      request_id: RequestId;
      type: 'assistant_message_discarded';
    }
  | {
      attempt_id: AttemptId;
      previous_locator: CanonicalContentLocator;
      occurrence: RuntimeClientToolOccurrence;
      metadata_ref?: ContentRef | null;
      type: 'tool_occurrence_rebound';
    }
  | {
      attempt_id: AttemptId;
      occurrence: RuntimeClientToolOccurrence;
      result: ToolExecutionResult;
      result_deferred: boolean;
      result_metadata_ref?: ContentRef | null;
      type: 'tool_result_committed';
    }
  | {
      /**
       * Identifies one attempt to execute an agent manifest.
       */
      attempt_id: string;
      occurrence?: RuntimeClientToolOccurrence | null;
      metadata_ref?: ContentRef | null;
      /**
       * The logical tool-call identity.
       */
      tool_call_id?: ToolCallId | null;
      /**
       * The canonical tool identity.
       */
      tool_id?: ToolId | null;
      type: 'tool_execution_started';
    }
  | {
      /**
       * Identifies one attempt to execute an agent manifest.
       */
      attempt_id: string;
      occurrence?: RuntimeClientToolOccurrence | null;
      metadata_ref?: ContentRef | null;
      /**
       * The logical tool-call identity.
       */
      tool_call_id?: ToolCallId | null;
      /**
       * The canonical tool identity.
       */
      tool_id?: ToolId | null;
      /**
       * The detached runtime execution instance for background work;
       * `None` for foreground executions (no fake id is invented).
       */
      execution_id?: ToolExecutionId | null;
      progress: ToolProgress1;
      type: 'tool_execution_progress';
    }
  | {
      /**
       * Identifies one attempt to execute an agent manifest.
       */
      attempt_id: string;
      occurrence?: RuntimeClientToolOccurrence | null;
      metadata_ref?: ContentRef | null;
      /**
       * The logical tool-call identity.
       */
      tool_call_id?: ToolCallId | null;
      /**
       * The canonical tool identity.
       */
      tool_id?: ToolId | null;
      result: ToolExecutionResult3;
      result_source?: JournalFieldRef | null;
      result_metadata_ref?: ContentRef | null;
      type: 'tool_execution_settled';
    }
  | {
      attempt_id?: AttemptId | null;
      descriptor: RuntimeClientMessageDescriptor;
      head: RuntimeClientMessageDescriptor[];
      transcript_cursor?: RuntimeClientTranscriptCursor | null;
      evicted_message_id?: MessageId | null;
      type: 'message_descriptor_committed';
    }
  | {
      /**
       * Exact display-head eviction; canonical history remains authoritative and readable.
       */
      evicted_message_id?: MessageId | null;
      /**
       * The committing attempt, when one is active.
       */
      attempt_id?: AttemptId | null;
      /**
       * The canonical conversation message.
       *
       * The `role` discriminator is stable: `user`, `assistant`, `tool`.
       * No additional top-level role exists.
       */
      message:
        | (UserMessageBlock & {
            role: 'user';
          })
        | (AssistantMessageBlock & {
            role: 'assistant';
          })
        | (ToolMessageBlock & {
            role: 'tool';
          });
      /**
       * The durable transcript position, absent for hidden Context facts.
       */
      transcript_cursor?: RuntimeClientTranscriptCursor | null;
      type: 'message_committed';
    }
  | {
      /**
       * Identifies one attempt to execute an agent manifest.
       */
      attempt_id: string;
      /**
       * The turn number of the request preparation.
       */
      turn: number;
      status: AgentStatusView1;
      /**
       * The composition this admission pushed out of the bounded window,
       * when the window was already full.
       *
       * `None` when nothing left the window — including for a replayed
       * observation of a composition the window already holds, which
       * admits nothing and therefore evicts nothing. A client removes
       * exactly this identity before applying the identity-keyed
       * admission, so replay stays idempotent and can never displace an
       * unrelated composition.
       */
      evicted_status_message_id?: MessageId | null;
      evicted_status_locator?: CanonicalContentLocator | null;
      type: 'agent_status_composed';
    }
  | {
      /**
       * Complete committed pending projection, in durable sequence order.
       */
      pending: InboundItemView[];
      /**
       * Bounded Followup head in native admission order.
       */
      followups?: InboundItemView[];
      /**
       * Total pending Followups, including those outside the head.
       */
      followup_total?: string;
      type: 'pending_inbound_changed';
    }
  | {
      /**
       * A conversation-scoped inbound sequence number.
       *
       * The sequence identifies one item of the conversation's inbound ordering
       * domain. It is **not**
       * [`RuntimeEventEnvelope`](rustx_types::events::types::RuntimeEventEnvelope)`::sequence`
       * and is never allocated from the Event Journal sequence; the durable
       * Pending Inbound Inbox owns allocation, and the first successful
       * acceptance of a conversation receives `1`.
       */
      sequence: string;
      message: UserMessageBlock2;
      /**
       * Pending messages have no transcript position.
       */
      transcript_cursor?: RuntimeClientTranscriptCursor | null;
      type: 'inbound_enqueued';
    }
  | {
      /**
       * A conversation-scoped inbound sequence number.
       *
       * The sequence identifies one item of the conversation's inbound ordering
       * domain. It is **not**
       * [`RuntimeEventEnvelope`](rustx_types::events::types::RuntimeEventEnvelope)`::sequence`
       * and is never allocated from the Event Journal sequence; the durable
       * Pending Inbound Inbox owns allocation, and the first successful
       * acceptance of a conversation receives `1`.
       */
      watermark: string;
      /**
       * The number of drained items.
       */
      count: number;
      /**
       * The drained message identities in inbound sequence order.
       */
      message_ids: MessageId[];
      type: 'inbound_drained';
    }
  | {
      domain: string;
      cut: ObservationCollectionCut;
      type: 'collection_changed';
    }
  | {
      position: number;
      evicted_job_id?: ToolExecutionId | null;
      job: RuntimeClientJob1;
      type: 'job_updated';
    }
  | {
      position: number;
      evicted_agent_id?: AgentId | null;
      agent: RuntimeClientAgent1;
      type: 'agent_updated';
    }
  | {
      capabilities: CapabilityView2;
      type: 'capability_updated';
    }
  | {
      plugins?: EffectivePlugins | null;
      model?: SessionModelView | null;
      model_status: RuntimeClientModelStatus;
      approval_mode: ExecutionPermissionMode;
      capabilities: CapabilityView3;
      resources: RuntimeClientResourcesView2;
      type: 'resource_generation_updated';
    }
  | {
      /**
       * The redacted session model state after the update.
       */
      model?: SessionModelView | null;
      model_status: RuntimeClientModelStatus;
      type: 'session_model_changed';
    }
  | {
      type: 'runtime_shutdown';
    }
  | {
      /**
       * The operation that failed persistently.
       */
      operation: string;
      /**
       * The human-readable failure diagnostic.
       */
      diagnostic: string;
      type: 'runtime_durability_failed';
    };
/**
 * The explicit Runtime Client transcript vocabulary.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientTranscriptItem".
 */
export type RuntimeClientTranscriptItem =
  | {
      turn: TurnProcessView;
      type: 'attempt_terminal';
    }
  | {
      /**
       * The canonical or durably accepted message.
       */
      message:
        | (UserMessageBlock & {
            role: 'user';
          })
        | (AssistantMessageBlock & {
            role: 'assistant';
          })
        | (ToolMessageBlock & {
            role: 'tool';
          });
      type: 'message';
    }
  | {
      /**
       * Identifies one durable runtime event.
       */
      event_id: string;
      /**
       * Event timestamp.
       */
      timestamp: string;
      /**
       * Owning Attempt; absent for native Scheduled work.
       */
      attempt_id?: AttemptId | null;
      /**
       * Owning turn; absent for native Scheduled work.
       */
      turn_id?: TurnId | null;
      /**
       * Interaction identity.
       */
      interaction_id: string;
      /**
       * Bounded durable subject.
       */
      subject:
        | {
            review: ReviewSpecification;
            type: 'review';
          }
        | {
            /**
             * Caller correlation for one native invocation. Capability source is
             * independently represented by [`ToolOrigin`].
             */
            invocation_id:
              | {
                  call_id: ToolCallId;
                  caller: 'agent';
                }
              | {
                  node: WorkflowNodeInstance;
                  /**
                   * Which call of the visit: 0, then one more per retry, so each call
                   * is its own invocation with its own approval and events.
                   */
                  retry?: number;
                  caller: 'workflow';
                }
              | {
                  attempt_id: AttemptId;
                  parent: ToolCallOccurrenceRef;
                  child_sequence: number;
                  caller: 'programmatic';
                };
            /**
             * Identifies a tool definition in the capability set.
             */
            tool_id: string;
            /**
             * The model-facing tool name.
             */
            tool_name: string;
            /**
             * The digest of the canonical model-issued arguments.
             */
            arguments_digest: string;
            /**
             * The bounded policy explanation shown to the client.
             */
            reason: string;
            type: 'approval';
          }
        | {
            invocation_id: ToolInvocationId;
            requester: InteractionRequester;
            questionnaire: QuestionnaireSpecification1;
            type: 'questionnaire';
          };
      type: 'interaction_requested';
    }
  | {
      /**
       * Identifies one durable runtime event.
       */
      event_id: string;
      /**
       * Event timestamp.
       */
      timestamp: string;
      /**
       * Owning Attempt; absent for native Scheduled work.
       */
      attempt_id?: AttemptId | null;
      /**
       * Owning turn; absent for native Scheduled work.
       */
      turn_id?: TurnId | null;
      /**
       * Interaction identity.
       */
      interaction_id: string;
      /**
       * Bounded durable settlement.
       */
      settlement:
        | {
            response: ReviewResponse;
            type: 'reviewed';
          }
        | {
            kind: ToolDeadlineKind;
            type: 'deadline_expired';
          }
        | {
            type: 'approved';
          }
        | {
            /**
             * The bounded client-facing denial reason.
             */
            reason: string;
            type: 'denied';
          }
        | {
            submission: QuestionnaireSubmission1;
            type: 'questionnaire_submitted';
          }
        | {
            type: 'questionnaire_declined';
          }
        | {
            /**
             * Why an operation was cancelled.
             */
            reason:
              | 'user_requested'
              | 'runtime_shutdown'
              | 'parent_cancelled'
              | 'subagent_execution_deadline_exceeded';
            type: 'cancelled';
          };
      type: 'interaction_settled';
    }
  | {
      sequence: number;
      invocation: ToolInvocationId;
      after_nodes: number;
      head: RuntimeClientDeliveryHead;
      type: 'workflow_delivery';
    }
  | {
      /**
       * Identifies one durable runtime event.
       */
      event_id: string;
      /**
       * Event timestamp.
       */
      timestamp: string;
      change: ConfigurationChange1;
      type: 'configuration_applied';
    };
/**
 * The externally meaningful state of one foreground tool execution.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ForegroundToolState".
 */
export type ForegroundToolState =
  | {
      /**
       * The assembled JSON arguments.
       */
      arguments: string;
      type: 'assembled';
    }
  | {
      /**
       * The assembled JSON arguments.
       */
      arguments: string;
      /**
       * The latest bounded progress, when any.
       */
      progress?: ToolProgress | null;
      type: 'running';
    }
  | {
      /**
       * The assembled JSON arguments.
       */
      arguments: string;
      result: ToolExecutionResult1;
      type: 'settled';
    };
/**
 * A copied label never claims that generation ran in the destination.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionTitleProvenance".
 */
export type SessionTitleProvenance =
  | {
      conversation_id: ConversationId;
      message_id: MessageId;
      call_id: AuxiliaryCallId;
      type: 'local';
    }
  | {
      source_session: SessionId;
      type: 'inherited';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionNodeOriginObservation".
 */
export type SessionNodeOriginObservation =
  | {
      type: 'new';
    }
  | {
      source_session: SessionId;
      source_node: SessionNodeId;
      source_surface_revision: SurfaceRevision;
      type: 'projection_fork';
    }
  | {
      source_session: SessionId;
      source_node: SessionNodeId;
      source_surface_revision: SurfaceRevision;
      source_message?: MessageId | null;
      source_message_ref?: SessionNodeValueRef | null;
      side: LineageSide;
      type: 'fork';
    };
/**
 * Bounded external outcomes shared by App Server and local presentation.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientSessionDeletionResult".
 */
export type RuntimeClientSessionDeletionResult =
  | {
      preview: RuntimeClientSessionDeletePreview;
      status: 'preview';
    }
  | {
      session_id: SessionId;
      status: 'deleted';
    }
  | {
      session_id: SessionId;
      status: 'stale';
    }
  | {
      session_id: SessionId;
      reason: RuntimeClientSessionDeletionBlocker;
      status: 'blocked';
    }
  | {
      session_id: SessionId;
      status: 'committed_cleanup_pending';
    }
  | {
      session_id: SessionId;
      status: 'committed_durability_uncertain';
    }
  | {
      session_id: SessionId;
      status: 'not_found';
    };
/**
 * Bounded safety summary. Resource identities and storage diagnostics stay native.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientSessionDeletionBlocker".
 */
export type RuntimeClientSessionDeletionBlocker =
  | {
      kind: 'resource_conflict';
    }
  | {
      kind: 'invalid_ownership';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AttachmentKind".
 */
export type AttachmentKind = 'writable';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ObservationSource2".
 */
export type ObservationSource2 = 'live';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CheckpointValueRepresentation".
 */
export type CheckpointValueRepresentation = 'utf8_text' | 'canonical_json_v1';
/**
 * Durable visit lifecycle; transient labels additionally require a live owner.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowNodeTraceState".
 */
export type WorkflowNodeTraceState =
  | {
      type: 'incomplete';
    }
  | {
      type: 'pending';
    }
  | {
      type: 'running';
    }
  | {
      reason: WorkflowWait;
      type: 'waiting';
    }
  | {
      type: 'draining';
    }
  | {
      outcome: WorkflowExecutionOutcome;
      type: 'settled';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginObservation".
 */
export type PluginObservation = 'server' | 'client' | 'last_observed' | 'unavailable';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "UnitApplication".
 */
export type UnitApplication =
  | {
      status: 'applied';
    }
  | {
      status: 'preparing';
    }
  | {
      status: 'ready';
    }
  | {
      diagnostic: string;
      status: 'failed';
    }
  | {
      diagnostic: string;
      status: 'uncertain';
    }
  | {
      status: 'process_restart';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginBoundary".
 */
export type PluginBoundary =
  | {
      kind: 'manifest';
    }
  | {
      kind: 'skills';
    }
  | {
      kind: 'mcp';
    }
  | {
      directory: string;
      kind: 'skill';
    }
  | {
      raw_server: string;
      kind: 'server';
    }
  | {
      kind: 'package_path';
    }
  | {
      kind: 'binding';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginDiagnosticCode".
 */
export type PluginDiagnosticCode =
  | 'invalid'
  | 'unknown_field'
  | 'ignored_extensions'
  | 'unsupported_transport'
  | 'unavailable'
  | 'disabled'
  | 'namespace_collision';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginSeverity".
 */
export type PluginSeverity = 'error' | 'warning' | 'notice';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginInventoryItem".
 */
export type PluginInventoryItem =
  | {
      kind: 'entry';
      item: PluginInventoryEntry;
    }
  | {
      kind: 'reference';
      item: PluginRef;
    }
  | {
      kind: 'component';
      item: PluginComponent;
    }
  | {
      kind: 'diagnostic';
      item: PluginDiagnostic;
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginBindingScope".
 */
export type PluginBindingScope = 'user' | 'workspace' | 'session';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginRelationship".
 */
export type PluginRelationship =
  | 'unbound'
  | 'owned'
  | 'inherited'
  | 'override'
  | 'disabled'
  | 'unavailable'
  | 'invalid'
  | 'collision';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginApplicationState".
 */
export type PluginApplicationState = 'saved' | 'pending' | 'applied' | 'unknown';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginComponent".
 */
export type PluginComponent =
  | {
      resource: PluginResourceKind;
      identity: string;
      hook_preview?: HookRule | null;
      disabled_by_package?: boolean;
      name: string;
      description: string;
      provenance: PluginProvenance;
      kind: 'resource';
    }
  | {
      description: string;
      name: string;
      raw_name: string;
      selected?: boolean | null;
      provenance: PluginProvenance;
      kind: 'skill';
    }
  | {
      id: McpServerId;
      raw_server: string;
      transport: PluginTransport;
      runs_on: PluginMachine;
      selection?: string[] | null;
      resources: boolean;
      preparation: PluginPreparation;
      preparation_diagnostic?: string | null;
      tool_count: number;
      probe_revision?: string | null;
      provenance: PluginProvenance;
      kind: 'mcp';
    }
  | {
      id: McpServerId;
      raw_tool: string;
      exposed_name: string;
      selected: boolean;
      provenance: PluginProvenance;
      kind: 'tool';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginResourceKind".
 */
export type PluginResourceKind = 'agent' | 'workflow' | 'hook';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginTransport".
 */
export type PluginTransport = 'managed_python' | 'stdio' | 'streamable_http';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginMachine".
 */
export type PluginMachine = 'server' | 'execution_client';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginPreparation".
 */
export type PluginPreparation = 'unprepared' | 'ready' | 'unavailable';
/**
 * The redacted client-facing description of a credential source.
 *
 * This is safe to place in Runtime Client results: it carries the source
 * *kind* and, for an environment reference, the variable *name*. It never
 * carries a credential value.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CredentialSourceView".
 */
export type CredentialSourceView =
  | {
      type: 'literal';
    }
  | {
      /**
       * The environment variable name (never its value).
       */
      variable: string;
      type: 'environment';
    };
/**
 * Values are never included: provenance cannot expose credentials or environment values.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Origin".
 */
export type Origin =
  | {
      kind: 'builtin';
    }
  | {
      document: string;
      base: string;
      kind: 'user';
    }
  | {
      document: string;
      base: string;
      kind: 'workspace';
    }
  | {
      document: string;
      base: string;
      kind: 'session';
    }
  | {
      base: string;
      kind: 'process';
    };
/**
 * Provider responses are reduced to a finite outcome. Raw upstream details
 * (including echoed credentials, headers, and configured request parameters)
 * never leave this check.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelProbeOutcome".
 */
export type ModelProbeOutcome = 'connected' | 'rejected' | 'unavailable' | 'timed_out';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HandlerKind".
 */
export type HandlerKind = 'command' | 'mcp_tool';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CatalogStatus".
 */
export type CatalogStatus =
  | 'disabled'
  | 'active'
  | 'missing_grant'
  | 'verification_required'
  | 'target_changed'
  | 'handler_unavailable';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PythonOutcome".
 */
export type PythonOutcome =
  | {
      names: string[];
      kind: 'names';
    }
  | {
      files: {
        [k: string]: string;
      };
      revision: string;
      kind: 'package';
    }
  | {
      kind: 'deleted';
    }
  | {
      ready: boolean;
      obsolete: string;
      bytes?: string | null;
      python: string;
      kind: 'environment';
    }
  | {
      tools: PythonFunction[];
      kind: 'tools';
    }
  | {
      output: string;
      kind: 'output';
    }
  | {
      kind: 'cancelled';
    }
  | {
      message: string;
      kind: 'error';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "OauthResult".
 */
export type OauthResult =
  | {
      url: string;
      flow: string;
      kind: 'login';
    }
  | {
      kind: 'connected';
    }
  | {
      scopes: string[];
      kind: 'insufficient_scope';
    }
  | {
      kind: 'disconnected';
    }
  | {
      kind: 'revocation_unavailable';
    }
  | {
      kind: 'failed';
    }
  | {
      kind: 'storage_unavailable';
    }
  | {
      kind: 'storage_corrupt';
    }
  | {
      kind: 'storage_write_failed';
    }
  | {
      kind: 'invalid_redirect';
    }
  | {
      kind: 'received';
    }
  | {
      kind: 'unsupported';
    }
  | {
      kind: 'client_required';
    }
  | {
      kind: 'denied';
    }
  | {
      kind: 'expired';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "McpProbeOutcome".
 */
export type McpProbeOutcome =
  | (
      | 'reachable'
      | 'preparation_failed'
      | 'connection_failed'
      | 'list_failed'
      | 'timed_out'
      | 'cancelled'
      | 'settlement_failed'
    )
  | 'incomplete';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ProcessPolicyImpact".
 */
export type ProcessPolicyImpact = 'hot' | 'restart';
/**
 * Whether native can bind a Session in a Workspace, and its model catalog.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionModelsView".
 */
export type SessionModelsView =
  | {
      catalog: ModelCatalogView;
      default_model: SessionModelConfig;
      kind: 'available';
    }
  | {
      diagnostic: string;
      kind: 'unavailable';
    };
/**
 * The outcome of one automatic repair observation. A source that never
 * needed repair has no receipt — nor has one whose receipt was withdrawn or
 * forgotten, so having none never proves a source valid.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ConfigRepairStatus".
 */
export type ConfigRepairStatus = 'repaired' | 'unresolved' | 'commit_uncertain';
/**
 * One deterministic edit of an authored source, in native vocabulary only:
 * never an authored key, identity or value.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ConfigRepairChange".
 */
export type ConfigRepairChange = {
  /**
   * The closed schema object the field was removed from: schema
   * property names, `*` for an open-map identity and `[n]` for a
   * zero-based array position; empty for the document root.
   */
  object_path: string;
  kind: 'removed_field';
};
/**
 * At most 32 identities of at most 256 UTF-8 bytes in one exact source cut.
 * Continuation checks `revision`; a replaced source never silently retargets.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowModelChoices".
 */
export type WorkflowModelChoices =
  | {
      revision: string;
      models: ModelRef[];
      next_offset?: number | null;
      type: 'models';
    }
  | {
      revision: string;
      model: ModelRef;
      profiles: ModelProfileId[];
      next_offset?: number | null;
      type: 'profiles';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowToolSourceKind".
 */
export type WorkflowToolSourceKind = 'mcp' | 'python';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowToolSourceState".
 */
export type WorkflowToolSourceState =
  | 'pending'
  | 'listed'
  | 'unsupported'
  | 'invalid'
  | 'preparation_failed'
  | 'execution_unavailable'
  | 'connection_failed'
  | 'list_failed'
  | 'timed_out'
  | 'cancelled'
  | 'settlement_failed';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowReferenceAvailability".
 */
export type WorkflowReferenceAvailability = 'available' | 'unavailable' | 'pending';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowReferenceCompatibility".
 */
export type WorkflowReferenceCompatibility = 'compatible' | 'incompatible' | 'unknown';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ErrorData".
 */
export type ErrorData =
  | {
      kind: 'connection_closed';
    }
  | {
      kind: 'environment_unauthorized';
    }
  | {
      kind: 'environment_resource_not_found';
    }
  | {
      kind: 'environment_capacity_or_conflict';
    }
  | {
      kind: 'session_input_invalid';
    }
  | {
      kind: 'session_input_source_changed';
    }
  | {
      kind: 'execution_unavailable';
    }
  | {
      reason: AuxiliaryFailure;
      kind: 'auxiliary';
    }
  | {
      reason: SessionFileReadFailure;
      kind: 'session_file_read';
    }
  | {
      kind: 'model_selection_conflict';
    }
  | {
      diagnostic: string;
      kind: 'model_unavailable';
    }
  | {
      reason: SessionArchivePrepareError;
      kind: 'archive_preparation_failed';
    }
  | {
      job_id: string;
      kind: 'unknown_job';
    }
  | {
      job_id: JobId;
      kind: 'job_settlement_unconfirmed';
    }
  | {
      job_id: string;
      kind: 'job_publication_abandoned';
    }
  | {
      agent_id: AgentId;
      kind: 'agent_not_delivered';
    }
  | {
      agent_id: AgentId;
      kind: 'agent_delivery_unknown';
    }
  | {
      agent_id: AgentId;
      kind: 'agent_stopping';
    }
  | {
      agent_id: AgentId;
      kind: 'agent_settlement';
    }
  | {
      agent_id: AgentId;
      kind: 'unknown_agent';
    }
  | {
      agent_id: AgentId;
      kind: 'agent_history_unavailable';
    }
  | {
      subagent_id: SubagentId;
      kind: 'unknown_subagent';
    }
  | {
      subagent_id: SubagentId;
      kind: 'subagent_history_unavailable';
    }
  | {
      kind: 'request_capacity';
    }
  | {
      kind: 'duplicate_request_id';
    }
  | {
      diagnostic: string;
      kind: 'observation_unavailable';
    }
  | {
      kind: 'content_source_unavailable';
    }
  | {
      kind: 'invalid_range';
    }
  | {
      kind: 'read_cut_expired';
    }
  | {
      kind: 'catalog_expired';
    }
  | {
      kind: 'catalog_item_too_large';
    }
  | {
      kind: 'observation_capacity_exceeded';
    }
  | {
      kind: 'observation_in_use';
    }
  | {
      kind: 'response_too_large';
    }
  | {
      kind: 'response_serialization_failed';
    }
  | {
      kind: 'outcome_unknown';
    }
  | {
      kind: 'residency_capacity';
    }
  | {
      kind: 'attachment_capacity';
    }
  | {
      kind: 'server_draining';
    }
  | {
      session_id: SessionId;
      kind: 'unknown_session';
    }
  | {
      session_id: SessionId;
      node_id: SessionNodeId;
      kind: 'unknown_node';
    }
  | {
      scope: SourceScope;
      expected: string;
      actual: string;
      kind: 'source_conflict';
    }
  | {
      reason: TransferRejection;
      kind: 'resource_transfer_rejected';
    }
  | {
      expected: string;
      actual: string;
      kind: 'stale_settings';
    }
  | {
      diagnostic: WorkflowDiagnostic;
      kind: 'workflow_invalid';
    }
  | {
      interaction: InteractionRef;
      kind: 'interaction_not_pending';
    }
  | {
      interaction: InteractionRef;
      kind: 'interaction_audit_failed';
    }
  | {
      kind: 'committed_durability_uncertain';
    }
  | {
      supported: number;
      requested: number;
      kind: 'unsupported_version';
    }
  | {
      kind: 'not_initialized';
    }
  | {
      kind: 'already_initialized';
    }
  | {
      kind: 'delivery_cancelled';
    }
  | {
      kind: 'observation_cancelled';
    }
  | {
      kind: 'subscription_superseded';
    }
  | {
      kind: 'stale_attachment';
    }
  | {
      kind: 'stale_runtime';
    }
  | {
      kind: 'steer_unavailable';
    }
  | {
      kind: 'invalid_state';
    }
  | {
      kind: 'invalid_params';
    }
  | {
      reason: HostUploadRefusal;
      kind: 'host_upload_rejected';
    }
  | {
      kind: 'resync_required';
    }
  | {
      kind: 'peer_uncertain';
    }
  | {
      kind: 'fleet_task_rejected';
    }
  | {
      kind: 'operation_failed';
    };
/**
 * Finite admission/read failures, independent of model and consumer outcomes.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliaryFailure".
 */
export type AuxiliaryFailure =
  'busy' | 'conflict' | 'scope_closed' | 'unavailable' | 'input_too_large';
/**
 * Closed file-access failures; diagnostics never become path authority.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionFileReadFailure".
 */
export type SessionFileReadFailure =
  | 'missing'
  | 'unauthorized'
  | 'unavailable'
  | 'not_regular'
  | 'replaced'
  | 'too_large'
  | 'capacity'
  | 'read_failed';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionArchivePrepareError".
 */
export type SessionArchivePrepareError =
  | 'unknown_session'
  | 'busy'
  | 'descendant_unavailable'
  | 'conversation_unavailable'
  | 'artifact_unavailable'
  | 'corrupt_authority'
  | 'storage'
  | 'cancelled';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TransferRejection".
 */
export type TransferRejection =
  | 'name_taken'
  | 'name_enabled'
  | 'protected_mcp_values'
  | 'same_directory'
  | 'plugin_import_source_denied';
/**
 * Why the broker or incremental verifier refused an upload step.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HostUploadRefusal".
 */
export type HostUploadRefusal =
  | 'capacity'
  | 'expired'
  | 'unknown-tag'
  | 'reserved-tag'
  | 'total-too-large'
  | 'invalid-encoding'
  | 'digest-mismatch'
  | 'gap'
  | 'out-of-order'
  | 'duplicate-outside-window'
  | 'conflict'
  | 'foreign'
  | 'late'
  | 'invalid-utf8'
  | 'incomplete'
  | 'metadata-mismatch';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Notification".
 */
export type Notification = {
  jsonrpc: JsonRpcVersion;
} & Notification1;
export type Notification1 =
  | {
      method: 'command/exec/outputDelta';
      params: OutputDelta;
    }
  | {
      method: 'fs/changed';
      params: Changed46;
    }
  | {
      method: 'thread/status/changed';
      params: ThreadStatusEntry;
    }
  | {
      method: 'thread/status/resyncRequired';
      params: {};
    }
  | {
      method: 'schedule/changed';
      params: {};
    }
  | {
      method: 'auxiliary/segment';
      params: {
        target: AttachmentTarget;
        registration_id: string;
        segment: AuxiliarySegment;
      };
    }
  | {
      method: 'session/ownershipRetired';
      params: {
        session_id: SessionId;
        /**
         * Exact decimal integer; independent of notification delivery sequence.
         */
        retired_through: string;
      };
    }
  | {
      method: 'configuration/changed';
      params: {
        application: BoundedSessionApplication;
      };
    }
  | {
      method: 'configuration/sourceRepairChanged';
      params: {
        target: SourceTarget;
        receipt?: ConfigRepairReceipt | null;
        /**
         * The native repair-ledger sequence this level is current at. Within
         * one App Server authority it orders this observation against every
         * other observation of the same source, including the
         * `repair_sequence` of a `configuration/sourcesRead`: the higher one
         * is the newer, and two at one sequence agree.
         */
        sequence: string;
      };
    }
  | {
      method: 'session/event';
      params: {
        registration_id: string;
        target: AttachmentTarget;
        cursor: RuntimeClientCursor;
        event: RuntimeClientEvent;
      };
    }
  | {
      method: 'session/observationUnavailable';
      params: {
        registration_id: string;
        target: AttachmentTarget;
        message: string;
      };
    }
  | {
      method: 'session/resyncRequired';
      params: {
        registration_id: string;
        target: AttachmentTarget;
        reason: ResyncReason;
        checkpoint_required: boolean;
        failed_at_cursor?: RuntimeClientCursor | null;
        after_cursor: RuntimeClientCursor;
        earliest_serviceable: RuntimeClientCursor;
      };
    }
  | {
      method: 'session/closed';
      params: {
        target: AttachmentTarget;
      };
    }
  | {
      method: 'session/summaryInvalidated';
      params: {
        session_id: SessionId;
        /**
         * Membership may have changed; reread the catalog and invalidate the named summary.
         * False invalidates only the named Session's display metadata.
         */
        catalog_changed: boolean;
      };
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "OutputStream".
 */
export type OutputStream = 'stdout' | 'stderr';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliarySegment".
 */
export type AuxiliarySegment =
  | {
      call_id: AuxiliaryCallId;
      request_id: RequestId;
      attempt: number;
      kind: 'reset';
    }
  | {
      call_id: AuxiliaryCallId;
      request_id: RequestId;
      attempt: number;
      start: string;
      end: string;
      text: string;
      kind: 'text';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ResyncReason".
 */
export type ResyncReason = 'replay_unavailable' | 'record_too_large';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ServerMessage".
 */
export type ServerMessage =
  | ServerRequest
  | {
      jsonrpc: JsonRpcVersion;
      method: ServerResolvedMethod;
      params: ServerRequestResolved;
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ServerRequest".
 */
export type ServerRequest = {
  jsonrpc: JsonRpcVersion;
  id: AppServerRequestId;
} & ServerRequest1;
export type ServerRequest1 =
  | {
      method: 'item/tool/call';
      params: HostToolCall;
    }
  | {
      method: 'item/interaction/request';
      params: {
        threadId: ConversationId;
        interaction: RuntimeClientInteractionHeader;
      };
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ServerResolvedMethod".
 */
export type ServerResolvedMethod = 'serverRequest/resolved';
/**
 * Client replies to live server-originated requests. RPC identity is scoped
 * to the server incarnation; it is never a tool execution or history ID.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ClientReply".
 */
export type ClientReply = ClientSuccess | ClientError;
/**
 * One Workflow node in the authoring/domain layer.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowNodeDefinition".
 */
export type WorkflowNodeDefinition =
  | {
      type: 'start';
    }
  | {
      source: WorkflowValue;
      offset: WorkflowValue;
      limit: number;
      type: 'read_content';
    }
  | {
      variables: {
        [k: string]: WorkflowValue;
      };
      template: string;
      type: 'template';
    }
  | {
      input: WorkflowValue;
      filter?: WorkflowListFilter | null;
      sort?: WorkflowListSort | null;
      limit?: number | null;
      extract?: WorkflowValue | null;
      type: 'list';
    }
  | {
      model?: WorkflowModelPolicy;
      input: WorkflowValue;
      instruction?: WorkflowValue[];
      classes: WorkflowClassifierClass[];
      type: 'classifier';
    }
  | {
      code_language: WorkflowCodeLanguage;
      variables: {
        [k: string]: WorkflowValue;
      };
      code: string;
      outputs: {
        [k: string]: WorkflowVarType;
      };
      retry?: WorkflowRetry | null;
      on_error?: WorkflowValueErrorStrategy;
      type: 'code';
    }
  | {
      grouped: boolean;
      groups: WorkflowAggregateGroup[];
      type: 'aggregate';
    }
  | {
      model?: WorkflowModelPolicy;
      /**
       * The prompt: a system message, then user and assistant turns.
       */
      messages: WorkflowModelMessage[];
      output: WorkflowModelOutput;
      /**
       * Retry a failed call before its failure is handled.
       */
      retry?: WorkflowRetry | null;
      /**
       * What a call that still failed does.
       */
      on_error?:
        | {
            type: 'stop';
          }
        | {
            text: string;
            structured_output?: unknown;
            type: 'default_value';
          }
        | {
            type: 'fail_branch';
          };
      type: 'model';
    }
  | {
      /**
       * Variables the body reads and an Assigner node writes, under the
       * Loop's own ID.
       */
      loop_variables?: WorkflowLoopVariable[];
      /**
       * Checked before the first round and after every round.
       */
      break_condition?: WorkflowPredicate | null;
      loop_count: number;
      body: WorkflowBlock1;
      type: 'loop';
    }
  | {
      /**
       * Closed, explicitly tagged value syntax; no evaluation of expression strings.
       */
      iterator:
        | {
            path: string[];
            type: 'reference';
          }
        | {
            value: unknown;
            type: 'literal';
          }
        | {
            fields: {
              [k: string]: WorkflowValue;
            };
            type: 'object';
          }
        | {
            items: WorkflowValue[];
            type: 'array';
          }
        | {
            parts: WorkflowValue[];
            type: 'template';
          };
      /**
       * Closed, explicitly tagged value syntax; no evaluation of expression strings.
       */
      output:
        | {
            path: string[];
            type: 'reference';
          }
        | {
            value: unknown;
            type: 'literal';
          }
        | {
            fields: {
              [k: string]: WorkflowValue;
            };
            type: 'object';
          }
        | {
            items: WorkflowValue[];
            type: 'array';
          }
        | {
            parts: WorkflowValue[];
            type: 'template';
          };
      is_parallel?: boolean;
      /**
       * Requested maximum rounds, subject to the run policy and live working set.
       */
      parallel_nums?: number;
      error_handle_mode?: WorkflowIterationErrorMode;
      /**
       * Join the rounds' arrays into one array.
       */
      flatten_output?: boolean;
      body: WorkflowBlock1;
      type: 'iteration';
    }
  | {
      type: 'loop_end';
    }
  | {
      items: WorkflowAssignment[];
      type: 'assigner';
    }
  | {
      /**
       * The Markdown shown to the person: fixed text and references, as
       * an Agent's task.
       */
      content: WorkflowValue[];
      actions: WorkflowReviewAction[];
      timeout_seconds: string;
      type: 'review';
    }
  | {
      selector: WorkflowToolSelector;
      arguments: WorkflowValue;
      result: WorkflowToolResult;
      /**
       * Call a failed Tool again before its failure is handled, as Dify's
       * tool node does; each call is its own invocation.
       */
      retry?: WorkflowRetry | null;
      /**
       * As Dify's error handling on its Agent and tool nodes, for a call that
       * failed or timed out once it is proven settled. Cancellation, an unknown
       * outcome, unproven settlement and a refused start still stop the run.
       */
      on_error?:
        | {
            type: 'stop';
          }
        | {
            value: unknown;
            type: 'default_value';
          }
        | {
            type: 'fail_branch';
          };
      type: 'tool';
    }
  | {
      /**
       * Omission selects general-purpose. Explicit IDs resolve exactly.
       */
      profile?: string;
      /**
       * The task instruction for this `AgentRun`: fixed text and explicit
       * references, as a Model message's content.
       */
      task: WorkflowValue[];
      /**
       * What the `AgentRun` returns: its final reply text, or a
       * structured value committed through `workflow_output`.
       */
      output:
        | {
            type: 'text';
          }
        | {
            schema: unknown;
            type: 'json_schema';
          };
      /**
       * As Dify's Agent output routes: the child picks one of these
       * exits through its required `switch` value.
       */
      routes?: WorkflowAgentRoute[];
      /**
       * Effective resource permission for this Agent entry only.
       */
      permissions?: ResourcePermissionSet | null;
      /**
       * As Dify's error handling on its Agent and tool nodes, for a call that
       * failed or timed out once it is proven settled. Cancellation, an unknown
       * outcome, unproven settlement and a refused start still stop the run.
       */
      on_error?:
        | {
            type: 'stop';
          }
        | {
            value: unknown;
            type: 'default_value';
          }
        | {
            type: 'fail_branch';
          };
      type: 'agent';
    }
  | {
      cases: WorkflowBranchCase[];
      type: 'branch';
    }
  | {
      outputs: WorkflowReturnOutput[];
      type: 'return';
    };
/**
 * Closed, explicitly tagged value syntax; no evaluation of expression strings.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowValue".
 */
export type WorkflowValue =
  | {
      path: string[];
      type: 'reference';
    }
  | {
      value: unknown;
      type: 'literal';
    }
  | {
      fields: {
        [k: string]: WorkflowValue;
      };
      type: 'object';
    }
  | {
      items: WorkflowValue[];
      type: 'array';
    }
  | {
      parts: WorkflowValue[];
      type: 'template';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowListOperator".
 */
export type WorkflowListOperator =
  | 'equal'
  | 'not_equal'
  | 'contains'
  | 'not_contains'
  | 'starts_with'
  | 'ends_with'
  | 'greater'
  | 'greater_equal'
  | 'less'
  | 'less_equal'
  | 'empty'
  | 'not_empty'
  | 'in'
  | 'not_in';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowSortOrder".
 */
export type WorkflowSortOrder = 'asc' | 'desc';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowModelPolicy".
 */
export type WorkflowModelPolicy =
  | {
      mode: 'session';
    }
  | {
      model: string;
      profile?: string | null;
      request_params?: {
        [k: string]: unknown;
      };
      max_output_tokens?: number | null;
      mode: 'explicit';
    };
/**
 * Typed Python/JavaScript main functions over the admitted workspace Bash tool.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowCodeLanguage".
 */
export type WorkflowCodeLanguage = 'python3' | 'javascript';
/**
 * The value types of a Loop variable, as Dify offers them.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowVarType".
 */
export type WorkflowVarType =
  | 'string'
  | 'number'
  | 'boolean'
  | 'object'
  | 'array[string]'
  | 'array[number]'
  | 'array[boolean]'
  | 'array[object]';
/**
 * As Dify's error handling on its Agent and tool nodes, for a call that
 * failed or timed out once it is proven settled. Cancellation, an unknown
 * outcome, unproven settlement and a refused start still stop the run.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowValueErrorStrategy".
 */
export type WorkflowValueErrorStrategy =
  | {
      type: 'stop';
    }
  | {
      value: unknown;
      type: 'default_value';
    }
  | {
      type: 'fail_branch';
    };
/**
 * Who speaks a Model prompt message.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowModelRole".
 */
export type WorkflowModelRole = 'system' | 'user' | 'assistant';
/**
 * The single authored output contract of a Workflow Model node.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowModelOutput".
 */
export type WorkflowModelOutput =
  | {
      type: 'text';
    }
  | {
      schema: unknown;
      type: 'json_schema';
    };
/**
 * Typed predicates. Equality requires matching scalar types; no coercion.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowPredicate".
 */
export type WorkflowPredicate =
  | {
      value: WorkflowValue;
      type: 'boolean';
    }
  | {
      left: WorkflowValue;
      right: WorkflowValue;
      type: 'equal';
    }
  | {
      left: WorkflowValue;
      right: WorkflowValue;
      type: 'not_equal';
    }
  | {
      left: WorkflowValue;
      right: WorkflowValue;
      type: 'greater';
    }
  | {
      left: WorkflowValue;
      right: WorkflowValue;
      type: 'greater_equal';
    }
  | {
      left: WorkflowValue;
      right: WorkflowValue;
      type: 'less';
    }
  | {
      left: WorkflowValue;
      right: WorkflowValue;
      type: 'less_equal';
    }
  | {
      left: WorkflowValue;
      right: WorkflowValue;
      type: 'contains';
    }
  | {
      left: WorkflowValue;
      right: WorkflowValue;
      type: 'not_contains';
    }
  | {
      left: WorkflowValue;
      right: WorkflowValue;
      type: 'starts_with';
    }
  | {
      left: WorkflowValue;
      right: WorkflowValue;
      type: 'ends_with';
    }
  | {
      value: WorkflowValue;
      type: 'empty';
    }
  | {
      value: WorkflowValue;
      type: 'not_empty';
    }
  | {
      predicate: WorkflowPredicate;
      type: 'not';
    }
  | {
      predicates: WorkflowPredicate[];
      type: 'and';
    }
  | {
      predicates: WorkflowPredicate[];
      type: 'or';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowPort".
 */
export type WorkflowPort = boolean | string;
/**
 * How an Iteration treats a round that failed.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowIterationErrorMode".
 */
export type WorkflowIterationErrorMode =
  'terminated' | 'continue_on_error' | 'remove_abnormal_output';
/**
 * Dify's write modes. `overwrite` writes a variable's value and `set` a
 * constant; both assign.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowWriteMode".
 */
export type WorkflowWriteMode =
  | 'overwrite'
  | 'clear'
  | 'set'
  | 'append'
  | 'extend'
  | 'remove_first'
  | 'remove_last'
  | 'increment'
  | 'decrement'
  | 'multiply'
  | 'divide';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowToolSelector".
 */
export type WorkflowToolSelector =
  | {
      name: string;
      origin: 'builtin';
    }
  | {
      source_id: string;
      name: string;
      origin: 'source';
    };
/**
 * What a Tool node commits, fixed by the Tool: its declared structured
 * result, or its text. Never provider text heuristics or a part index.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowToolResult".
 */
export type WorkflowToolResult =
  | {
      schema: unknown;
      type: 'json';
    }
  | {
      type: 'text';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowNoteTheme".
 */
export type WorkflowNoteTheme = 'blue' | 'cyan' | 'green' | 'yellow' | 'pink' | 'violet';
/**
 * Presentation order targets a specific authored list. Schema `path` contains
 * property names (not JSON pointers); missing/new fields append in key order.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowOrderTarget".
 */
export type WorkflowOrderTarget =
  | {
      block: WorkflowBlockStep[];
      path: WorkflowSchemaStep[];
      kind: 'block_input';
    }
  | {
      address: WorkflowNodeAddress;
      path: WorkflowSchemaStep[];
      kind: 'node_output';
    };
/**
 * An exact position in a schema, independent of value-reference semantics.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowSchemaStep".
 */
export type WorkflowSchemaStep =
  | {
      name: string;
      kind: 'property';
    }
  | {
      kind: 'items';
    };
/**
 * One mode entry on a resource permission object.
 *
 * Automatic model review is never a resource enum value: it is Automatic
 * mode's built-in `default` behavior.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ResourcePermissionValue".
 */
export type ResourcePermissionValue = 'default' | 'allow' | 'ask' | 'deny';
/**
 * As Dify's error handling, for a call that failed or timed out after its
 * retries. Cancellation, an unknown outcome and authority errors still stop
 * the run.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowModelErrorStrategy".
 */
export type WorkflowModelErrorStrategy =
  | {
      type: 'stop';
    }
  | {
      text: string;
      structured_output?: unknown;
      type: 'default_value';
    }
  | {
      type: 'fail_branch';
    };
/**
 * The authored output contract of a Workflow Agent node, as Dify's Agent:
 * the final reply is the `text` variable, or a declared schema adds the
 * reserved `workflow_output` terminal and its fields are the variables.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowAgentOutput".
 */
export type WorkflowAgentOutput =
  | {
      type: 'text';
    }
  | {
      schema: unknown;
      type: 'json_schema';
    };
/**
 * Input provenance is not execution ownership. Derived bodies have no canonical identity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceInputProvenance".
 */
export type TraceInputProvenance =
  | {
      source?: CanonicalMessageRef | null;
      conversation_id: ConversationId;
      content_digest: string;
      locator?: CanonicalContentLocator | null;
      message_id_source?: ContentBinding | null;
      type: 'original';
    }
  | {
      sources: CanonicalMessageRef[];
      checkpoint_sources: CheckpointSourceRef[];
      transformations: SemanticTransformation[];
      truncated: boolean;
      type: 'derived';
    }
  | {
      type: 'request_only';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SemanticTransformation".
 */
export type SemanticTransformation =
  'code_mode_reset' | 'summary' | 'image_downgrade' | 'upload_rendering';
/**
 * The role of one reconstructed request item.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceMessageRole".
 */
export type TraceMessageRole = 'user' | 'assistant' | 'tool';
/**
 * The closed projected content vocabulary.
 *
 * Each variant is a semantic the browser can render with the matching
 * presentation primitive: prose as Markdown, structure as a JSON reader,
 * source as code, artifacts through the existing durable carrier.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceContentBlock".
 */
export type TraceContentBlock =
  | {
      text: TraceText;
      type: 'runtime_archive';
    }
  | {
      text: TraceText;
      type: 'text';
    }
  | {
      text: TraceText;
      text_absent?: boolean;
      has_provider_state?: boolean;
      type: 'reasoning';
    }
  | {
      text: TraceText;
      type: 'refusal';
    }
  | {
      value: TraceJson;
      type: 'json';
    }
  | {
      call_id: ToolCallId;
      tool_id: ToolId;
      name: string;
      arguments: TraceJson;
      type: 'tool_call';
    }
  | {
      call_id: ToolCallId;
      tool_id: ToolId;
      outcome: TraceToolOutcome;
      blocks: TraceContentBlock[];
      truncated: boolean;
      type: 'tool_result';
    }
  | {
      artifact: TraceArtifact;
      alt?: string | null;
      /**
       * A bound image is identified by the containing request and artifact ID.
       */
      frozen_bytes?: number | null;
      type: 'image';
    }
  | {
      artifact: TraceArtifact;
      description?: string | null;
      type: 'file';
    }
  | {
      name: string;
      batch_id?: string | null;
      type: 'upload';
    };
/**
 * The rustX-owned logical identity of a context contributor.
 *
 * The identity is independent from registration order, process-local object
 * identity, and package/content generation.  The Context Assembly boundary
 * derives trusted native provenance itself; contributors never provide it.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ContextContributorIdentity".
 */
export type ContextContributorIdentity =
  | {
      Native: NativeContextContributor;
    }
  | {
      CertifiedExtension: CertifiedExtensionIdentity;
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceContributionPresentation".
 */
export type TraceContributionPresentation = {
  AgentStatus: AgentStatusView;
};
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HookContextReason".
 */
export type HookContextReason =
  | 'included'
  | 'no_context'
  | 'contribution_limit'
  | 'step_limit'
  | 'input_limit'
  | 'recovery_limit';
/**
 * Preparation strategy, not another model capability or user-facing setting.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "StructuredOutputStrategy".
 */
export type StructuredOutputStrategy =
  | ('native' | 'prompt')
  | {
      prompt_fallback: {
        operation_id: CompactionOperationId;
      };
    };
/**
 * How far one Tool call progressed, by its own native evidence.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceToolLifecycle".
 */
export type TraceToolLifecycle = 'proposed' | 'started' | 'settled';
/**
 * The closed native inspection families. Request bodies use their existing indexed layout.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceInspectionContent".
 */
export type TraceInspectionContent =
  | {
      run: HookRunIdentity;
      outcome?: HookOutcome | null;
      disposition?: HookDisposition | null;
      type: 'hook';
    }
  | {
      type: 'lifecycle';
    }
  | {
      page: TraceInspectionCompactionCalls;
      checkpoint?: RuntimeClientProjectionHeadView | null;
      type: 'compaction';
    }
  | {
      definition: TraceToolDefinitionSelection;
      type: 'tool';
    }
  | {
      page: TraceInspectionMessages;
      type: 'messages';
    }
  | {
      run_id: WorkflowRunId;
      workflow_id: WorkflowId;
      type: 'workflow';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HookOutcome".
 */
export type HookOutcome =
  | {
      reply: HookDecision;
      status: 'returned';
    }
  | {
      detail: string;
      status: 'handler_failed';
    }
  | {
      status: 'timed_out';
    }
  | {
      status: 'outcome_unknown';
    }
  | {
      status: 'phase_budget_exhausted';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HookDecision".
 */
export type HookDecision =
  | {
      decision: 'allow';
    }
  | {
      reason: string;
      decision: 'deny';
    }
  | {
      decision: 'observe';
    }
  | {
      text: string;
      decision: 'additional_context';
    }
  | {
      reason: string;
      decision: 'continue_once';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HookDisposition".
 */
export type HookDisposition =
  | 'applied'
  | 'observed'
  | 'included'
  | 'omitted'
  | 'denied'
  | 'phase_budget_exhausted'
  | 'skipped_by_native_policy'
  | 'skipped_after_decision'
  | 'skipped_after_prior_failure'
  | 'displaced_by_cancellation'
  | 'displaced_by_steering'
  | 'displaced_by_recovery_terminal'
  | 'displaced_by_revision'
  | 'observed_before_attempt_terminal'
  | 'recorded_before_recovery_terminal';
/**
 * Absence is proved by the original catalog; unavailable means its relationship cannot be read.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceToolDefinitionSelection".
 */
export type TraceToolDefinitionSelection =
  | {
      field: TraceFieldSource;
      type: 'available';
    }
  | {
      type: 'absent';
    }
  | {
      type: 'unavailable';
    };
/**
 * Provenance of inbound information.
 *
 * Provenance is metadata; it never changes the message role.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "UserSource".
 */
export type UserSource =
  | 'human'
  | {
      agent: {
        /**
         * Identifies an Agent independently of its finite activations.
         * For a continuable child, this is the durable Agent-domain identity of
         * its child Conversation and remains unchanged across resume.
         */
        agent_id: string;
      };
    }
  | {
      session: {
        session_id: string;
        name: string;
      };
    }
  | 'fleet'
  | 'external_system'
  | 'runtime'
  | {
      extension: {
        /**
         * The stable logical key of one certified extension.
         *
         * Package/content attestation is intentionally not part of this type.  A
         * package may be upgraded while preserving its logical ordering identity;
         * the assembly generation records the attestation separately.
         */
        contributor: string;
      };
    };
/**
 * The exact native producer of one admitted request Context fact.
 *
 * Request-scoped canonical Context has exactly one admission path — Context
 * Assembly — and that path derives exactly two provenances, so this
 * vocabulary is closed at two cases. The remaining `UserSource`
 * namespaces belong to other core-owned inbound paths and cannot reach
 * request Context; a snapshot identity that claimed one would be an
 * invariant violation, reported as such rather than widening this type.
 *
 * A certified extension keeps its **exact** logical identity. A coarse
 * namespace would make two different extensions contributing the same
 * context family indistinguishable in Trace, which is precisely the
 * question a reader asks about extension-owned context. The identity is
 * assigned by rustX during admission; a contributor never supplies it.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceContextSource".
 */
export type TraceContextSource =
  | {
      type: 'runtime';
    }
  | {
      contributor: CertifiedExtensionIdentity;
      type: 'certified_extension';
    };
/**
 * A real native execution origin. Scheduled work has no Human Attempt.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowRunOrigin".
 */
export type WorkflowRunOrigin =
  | {
      attempt_id: AttemptId;
      occurrence?: ToolCallOccurrenceRef | null;
      type: 'tool';
    }
  | {
      attempt_id: AttemptId;
      parent: ToolCallOccurrenceRef;
      child_sequence: number;
      type: 'programmatic';
    }
  | {
      start_id: ScheduledWorkflowStartId;
      type: 'scheduled';
    };
/**
 * The bounded native interaction vocabulary of the 0.1 protocol.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InteractionKind".
 */
export type InteractionKind =
  | {
      review: ReviewSpecification;
      subject_digest: string;
      type: 'review';
    }
  | {
      /**
       * Caller correlation for one native invocation. Capability source is
       * independently represented by [`ToolOrigin`].
       */
      invocation_id:
        | {
            call_id: ToolCallId;
            caller: 'agent';
          }
        | {
            node: WorkflowNodeInstance;
            /**
             * Which call of the visit: 0, then one more per retry, so each call
             * is its own invocation with its own approval and events.
             */
            retry?: number;
            caller: 'workflow';
          }
        | {
            attempt_id: AttemptId;
            parent: ToolCallOccurrenceRef;
            child_sequence: number;
            caller: 'programmatic';
          };
      /**
       * Identifies a tool definition in the capability set.
       */
      tool_id: string;
      /**
       * The safe model-facing tool name.
       */
      tool_name: string;
      /**
       * The registry-resolved tool origin.
       */
      origin:
        | {
            host: {
              namespace?: string | null;
              name: string;
            };
          }
        | 'builtin'
        | {
            mcp: {
              server_id: McpServerId;
              /**
               * Workspace origin for a workspace-authored MCP definition.
               */
              source?: string | null;
              /**
               * Frozen behavior hints from the selected tool declaration.
               */
              annotations?: McpToolAnnotations | null;
              /**
               * The Agent Plugins package that generated this registration.
               *
               * A plugin registration deliberately keeps three identities apart:
               * the plugin-qualified `server_id`, the model-visible exposed name in
               * [`ToolDefinition::name`], and the original raw server/tool names the
               * MCP peer actually routes and authorizes. This field carries the last
               * two, so no consumer ever has to parse an exposed alias.
               */
              plugin?: PluginToolOrigin | null;
            };
          }
        | {
            managed_python: {
              package: string;
            };
          };
      /**
       * The resolved execution ownership of one canonical invocation.
       *
       * The runtime resolves ownership before dispatch from the tool's declared
       * policy or the native Bash background argument.
       */
      mode: 'foreground' | 'background';
      /**
       * The runtime-wide execution-permission mode.
       *
       * Modes are built into Rust and are not extensible through TOML presets.
       * Changing mode never changes Tool Registry membership, model-facing names,
       * tool Schema, MCP discovery, or capability selection.
       */
      approval_mode: 'plan' | 'automatic' | 'full_access';
      elevation_reason?: string | null;
      /**
       * Execution target's working directory, when applicable.
       */
      cwd?: string | null;
      /**
       * The already validated business arguments.  This is descriptive
       * data only; it is never accepted back as replacement input.
       */
      arguments: {
        [k: string]: unknown;
      };
      /**
       * The native policy's bounded explanation for asking.
       */
      reason: string;
      type: 'approval';
    }
  | {
      invocation_id: ToolInvocationId;
      requester: InteractionRequester1;
      questionnaire: QuestionnaireSpecification2;
      type: 'questionnaire';
    };
/**
 * The exact shape of a legal answer to one question.
 *
 * This is the whole provider-independent vocabulary. It is deliberately a
 * closed set of concrete cases rather than a JSON Schema interpreter: every
 * producer must map into one of these or refuse, and every consumer can
 * render and validate all of them.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AnswerSpecification".
 */
export type AnswerSpecification =
  | {
      /**
       * The inclusive minimum Unicode scalar count, when the producer declares one.
       */
      min_length?: number | null;
      /**
       * The inclusive maximum Unicode scalar count, when the producer declares one.
       */
      max_length?: number | null;
      /**
       * The declared text shape, when the producer declares one.
       */
      format?: TextFormat | null;
      type: 'text';
    }
  | {
      /**
       * The inclusive minimum, when the producer declares one.
       */
      minimum?: FiniteNumber | null;
      /**
       * The inclusive maximum, when the producer declares one.
       */
      maximum?: FiniteNumber | null;
      type: 'number';
    }
  | {
      /**
       * The inclusive minimum, when the producer declares one.
       */
      minimum?: (ExactInteger & ExactInteger1) | null;
      /**
       * The inclusive maximum, when the producer declares one.
       */
      maximum?: (ExactInteger & ExactInteger1) | null;
      type: 'integer';
    }
  | {
      type: 'boolean';
    }
  | {
      /**
       * Optional external destination for explicit, user-initiated navigation.
       */
      external_url?: string | null;
      /**
       * The finite declared options, addressed by index.
       */
      options: OptionSpecification[];
      /**
       * Whether a free-text answer outside the declared options is legal.
       */
      allow_custom: boolean;
      type: 'single_choice';
    }
  | {
      /**
       * The finite declared options, addressed by index.
       */
      options: OptionSpecification[];
      /**
       * The inclusive lower bound on how many options a submitted answer selects.
       */
      min_selected: number;
      /**
       * The inclusive upper bound on how many options a submitted answer selects.
       */
      max_selected: number;
      /**
       * Whether a free-text answer outside the declared options is legal.
       */
      allow_custom: boolean;
      type: 'multi_choice';
    };
/**
 * A typed response to one native interaction.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InteractionResponse".
 */
export type InteractionResponse =
  | {
      response: ReviewResponse;
      type: 'review';
    }
  | {
      /**
       * The finite approval decision.  It has no tool arguments.
       */
      decision:
        | {
            type: 'allow';
          }
        | {
            /**
             * A bounded client-facing reason.
             */
            reason: string;
            type: 'deny';
          };
      type: 'approval';
    }
  | {
      /**
       * A submitted answer set or explicit decline.
       */
      response:
        | {
            type: 'submitted';
            value: QuestionnaireSubmission2;
          }
        | {
            type: 'declined';
          };
      type: 'questionnaire';
    };
/**
 * A typed answer decision accepted from a Runtime Client.
 *
 * Which variants are legal for a given question is decided by that question's
 * [`AnswerSpecification`], not by the client.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "QuestionnaireAnswer".
 */
export type QuestionnaireAnswer =
  | {
      type: 'text';
      value: TextAnswer;
    }
  | {
      type: 'number';
      value: NumberAnswer;
    }
  | {
      type: 'integer';
      value: IntegerAnswer;
    }
  | {
      type: 'boolean';
      value: BooleanAnswer;
    }
  | {
      type: 'option';
      value: OptionAnswer;
    }
  | {
      type: 'options';
      value: OptionsAnswer;
    }
  | {
      type: 'custom';
      value: CustomAnswer;
    };
/**
 * The finite approval decision accepted from a client.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ApprovalDecision".
 */
export type ApprovalDecision =
  | {
      type: 'allow';
    }
  | {
      /**
       * A bounded client-facing reason.
       */
      reason: string;
      type: 'deny';
    };
/**
 * The two valid terminal responses to a questionnaire.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "QuestionnaireResponse".
 */
export type QuestionnaireResponse =
  | {
      type: 'submitted';
      value: QuestionnaireSubmission2;
    }
  | {
      type: 'declined';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HostToolContent".
 */
export type HostToolContent = {
  text: string;
  type: 'inputText';
};
/**
 * Direction-specific server output. Generic client replies cannot weaken
 * validation of typed server responses sharing the same JSON-RPC envelope.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ServerOutput".
 */
export type ServerOutput = Response | Notification | ServerMessage;
/**
 * A parsing/validation failure of **one** Skill package.
 *
 * Every variant identifies the responsible candidate. A failure here
 * excludes exactly that candidate and is preserved verbatim inside
 * [`SkillDiagnostic::PackageInvalid`]; it never fails discovery, and it
 * never suppresses an unrelated valid package.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SkillPackageError".
 */
export type SkillPackageError =
  | {
      directory: string;
      cause: 'malformed_frontmatter';
    }
  | {
      directory: string;
      cause: 'invalid_description';
    }
  | {
      path: string;
      cause: 'unrepresentable_root';
    };
/**
 * Where a [`TokenMeasurement`] came from.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TokenMeasurementSource".
 */
export type TokenMeasurementSource = 'provider_reported' | 'provider_anchored' | 'estimated';
/**
 * A normalized runtime-owned execution error.
 *
 * `RuntimeError` describes failures of the runtime itself, distinct from
 * normalized model errors (`ModelError`) and tool execution statuses.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeError".
 */
export type RuntimeError =
  | {
      /**
       * Human-readable diagnostic message.
       */
      message: string;
      type: 'internal';
    }
  | {
      /**
       * Human-readable diagnostic message.
       */
      message: string;
      type: 'invalid_state';
    }
  | {
      /**
       * Human-readable diagnostic message.
       */
      message: string;
      type: 'unsupported';
    }
  | {
      type: 'missing_workflow_output';
    }
  | {
      /**
       * The consecutive malformed tool batches that ended the attempt.
       */
      batches: number;
      type: 'malformed_tool_call_limit';
    }
  | {
      /**
       * Human-readable diagnostic message.
       */
      message: string;
      type: 'durable_store';
    }
  | {
      /**
       * Human-readable diagnostic message.
       */
      message: string;
      type: 'contract_violation';
    }
  | {
      /**
       * Human-readable diagnostic message.
       */
      message: string;
      type: 'context_preparation_failed';
    }
  | {
      /**
       * Human-readable diagnostic message.
       */
      message: string;
      type: 'context_compaction_failed';
    }
  | {
      /**
       * The policy's bounded rejection reason.
       */
      reason: string;
      type: 'pre_step_rejected';
    }
  | {
      /**
       * Human-readable diagnostic message.
       */
      message: string;
      type: 'pre_step_policy_failed';
    }
  | {
      /**
       * Human-readable diagnostic message.
       */
      message: string;
      type: 'tool_result_observation_failed';
    }
  | {
      /**
       * The bounded recovery diagnostic: which durable evidence settled
       * the attempt and what remained indeterminate.
       */
      message: string;
      type: 'restart_interrupted';
    }
  | {
      /**
       * Human-readable diagnostic message.
       */
      message: string;
      type: 'deferred_context_rejected';
    };
/**
 * The semantic phase at which a tool call was cancelled.
 *
 * This is a closed, provider-independent fact owned by the canonical tool
 * result contract and shared by foreground and background runtime-owned
 * results. The foreground Agent Loop selects it from its per-call executor
 * start frontier; the background registry selects it from its detached-runner
 * frontier. Executors may report a provisional physical cancellation status,
 * but they do not own the canonical phase classification. Clients only
 * consume or project the canonical typed fact; provider adapters likewise
 * translate that fact without inferring its phase.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolCancellationPhase".
 */
export type ToolCancellationPhase = 'before_start' | 'during_execution';
/**
 * Typed kind of inbound information.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InboundKind".
 */
export type InboundKind =
  | 'actionable'
  | 'inject'
  | 'required_result'
  | 'queued_message'
  | {
      goal_continuation: GoalRef;
    }
  | 'message'
  | {
      context: ContextKind;
    };
/**
 * The bounded terminal answer facts used by all interaction layers.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InteractionSubject".
 */
export type InteractionSubject =
  | {
      review: ReviewSpecification;
      type: 'review';
    }
  | {
      /**
       * Caller correlation for one native invocation. Capability source is
       * independently represented by [`ToolOrigin`].
       */
      invocation_id:
        | {
            call_id: ToolCallId;
            caller: 'agent';
          }
        | {
            node: WorkflowNodeInstance;
            /**
             * Which call of the visit: 0, then one more per retry, so each call
             * is its own invocation with its own approval and events.
             */
            retry?: number;
            caller: 'workflow';
          }
        | {
            attempt_id: AttemptId;
            parent: ToolCallOccurrenceRef;
            child_sequence: number;
            caller: 'programmatic';
          };
      /**
       * Identifies a tool definition in the capability set.
       */
      tool_id: string;
      /**
       * The model-facing tool name.
       */
      tool_name: string;
      /**
       * The digest of the canonical model-issued arguments.
       */
      arguments_digest: string;
      /**
       * The bounded policy explanation shown to the client.
       */
      reason: string;
      type: 'approval';
    }
  | {
      invocation_id: ToolInvocationId;
      requester: InteractionRequester;
      questionnaire: QuestionnaireSpecification1;
      type: 'questionnaire';
    };
/**
 * The distinct durable terminal settlements of one interaction.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InteractionSettlement".
 */
export type InteractionSettlement =
  | {
      response: ReviewResponse;
      type: 'reviewed';
    }
  | {
      kind: ToolDeadlineKind;
      type: 'deadline_expired';
    }
  | {
      type: 'approved';
    }
  | {
      /**
       * The bounded client-facing denial reason.
       */
      reason: string;
      type: 'denied';
    }
  | {
      submission: QuestionnaireSubmission1;
      type: 'questionnaire_submitted';
    }
  | {
      type: 'questionnaire_declined';
    }
  | {
      /**
       * Why an operation was cancelled.
       */
      reason:
        | 'user_requested'
        | 'runtime_shutdown'
        | 'parent_cancelled'
        | 'subagent_execution_deadline_exceeded';
      type: 'cancelled';
    };
/**
 * The externally meaningful phase of one attempt.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientAttemptPhase".
 */
export type RuntimeClientAttemptPhase =
  | {
      type: 'incomplete';
    }
  | {
      type: 'admitted';
    }
  | {
      type: 'running';
    }
  | {
      /**
       * The platform-level terminal settlement.
       */
      outcome:
        | {
            /**
             * The normalized finish reason.
             */
            finish_reason:
              | {
                  type: 'stop';
                }
              | {
                  type: 'tool_calls';
                }
              | {
                  type: 'length';
                }
              | {
                  type: 'content_filter';
                }
              | {
                  type: 'refusal';
                }
              | {
                  /**
                   * The original provider reason, preserved for diagnostics.
                   */
                  reason: string;
                  type: 'other';
                };
            /**
             * The original reason exceeds its finite inline preview.
             */
            finish_reason_deferred?: boolean;
            /**
             * Exact allowlisted reason bytes at the published native cut.
             */
            finish_reason_source?: JournalFieldRef | null;
            type: 'completed';
          }
        | {
            /**
             * Why an operation was cancelled.
             */
            reason:
              | 'user_requested'
              | 'runtime_shutdown'
              | 'parent_cancelled'
              | 'subagent_execution_deadline_exceeded';
            type: 'cancelled';
          }
        | {
            type: 'timed_out';
          }
        | {
            /**
             * Which limit was exceeded.
             */
            limit: 'max_turns' | 'max_tool_calls' | 'max_runtime_seconds';
            type: 'limit_exceeded';
          }
        | {
            /**
             * The normalized client-visible failure of one attempt.
             *
             * This is the external projection of the internal [`AttemptFailure`](rustx_types::events::types::AttemptFailure): provider-specific fields
             * (such as the raw provider error code) never appear here.
             */
            error:
              | {
                  /**
                   * Error classes the runtime distinguishes for retry/termination decisions.
                   * Provider SDK error structs never cross this boundary.
                   */
                  kind:
                    | 'invalid_request'
                    | 'authentication'
                    | 'rate_limit'
                    | 'timeout'
                    | 'transport'
                    | 'provider_error'
                    | 'context_window_exceeded'
                    | 'cancelled'
                    | 'unsupported'
                    | 'native_format_unsupported'
                    | 'structured_output_contract_violation'
                    | 'malformed_tool_proposal'
                    | 'generation_degenerated'
                    | 'generation_budget_exceeded';
                  /**
                   * The normalized human-readable message.
                   */
                  message: string;
                  /**
                   * The retry hint, when the provider reported one.
                   */
                  retry_after_ms?: string | null;
                  type: 'model';
                }
              | {
                  /**
                   * The normalized runtime error.
                   */
                  error:
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'internal';
                      }
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'invalid_state';
                      }
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'unsupported';
                      }
                    | {
                        type: 'missing_workflow_output';
                      }
                    | {
                        /**
                         * The consecutive malformed tool batches that ended the attempt.
                         */
                        batches: number;
                        type: 'malformed_tool_call_limit';
                      }
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'durable_store';
                      }
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'contract_violation';
                      }
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'context_preparation_failed';
                      }
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'context_compaction_failed';
                      }
                    | {
                        /**
                         * The policy's bounded rejection reason.
                         */
                        reason: string;
                        type: 'pre_step_rejected';
                      }
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'pre_step_policy_failed';
                      }
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'tool_result_observation_failed';
                      }
                    | {
                        /**
                         * The bounded recovery diagnostic: which durable evidence settled
                         * the attempt and what remained indeterminate.
                         */
                        message: string;
                        type: 'restart_interrupted';
                      }
                    | {
                        /**
                         * Human-readable diagnostic message.
                         */
                        message: string;
                        type: 'deferred_context_rejected';
                      };
                  type: 'runtime';
                };
            /**
             * The normalized diagnostic exceeds its finite inline preview.
             */
            error_deferred?: boolean;
            /**
             * Normalized diagnostic source; never a raw provider error.
             */
            error_source?: JournalFieldRef | null;
            type: 'failed';
          };
      type: 'settled';
    };
/**
 * The platform-level settlement outcome of one attempt.
 *
 * Provider finish reasons, runtime cancellation, timeout, limit
 * exhaustion, and runtime failure are distinct and never collapsed into
 * one string. A normalized model failure exposes its kind, message, and
 * retry hint — never the provider-specific error code.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientOutcome".
 */
export type RuntimeClientOutcome =
  | {
      /**
       * The normalized finish reason.
       */
      finish_reason:
        | {
            type: 'stop';
          }
        | {
            type: 'tool_calls';
          }
        | {
            type: 'length';
          }
        | {
            type: 'content_filter';
          }
        | {
            type: 'refusal';
          }
        | {
            /**
             * The original provider reason, preserved for diagnostics.
             */
            reason: string;
            type: 'other';
          };
      /**
       * The original reason exceeds its finite inline preview.
       */
      finish_reason_deferred?: boolean;
      /**
       * Exact allowlisted reason bytes at the published native cut.
       */
      finish_reason_source?: JournalFieldRef | null;
      type: 'completed';
    }
  | {
      /**
       * Why an operation was cancelled.
       */
      reason:
        | 'user_requested'
        | 'runtime_shutdown'
        | 'parent_cancelled'
        | 'subagent_execution_deadline_exceeded';
      type: 'cancelled';
    }
  | {
      type: 'timed_out';
    }
  | {
      /**
       * Which limit was exceeded.
       */
      limit: 'max_turns' | 'max_tool_calls' | 'max_runtime_seconds';
      type: 'limit_exceeded';
    }
  | {
      /**
       * The normalized client-visible failure of one attempt.
       *
       * This is the external projection of the internal [`AttemptFailure`](rustx_types::events::types::AttemptFailure): provider-specific fields
       * (such as the raw provider error code) never appear here.
       */
      error:
        | {
            /**
             * Error classes the runtime distinguishes for retry/termination decisions.
             * Provider SDK error structs never cross this boundary.
             */
            kind:
              | 'invalid_request'
              | 'authentication'
              | 'rate_limit'
              | 'timeout'
              | 'transport'
              | 'provider_error'
              | 'context_window_exceeded'
              | 'cancelled'
              | 'unsupported'
              | 'native_format_unsupported'
              | 'structured_output_contract_violation'
              | 'malformed_tool_proposal'
              | 'generation_degenerated'
              | 'generation_budget_exceeded';
            /**
             * The normalized human-readable message.
             */
            message: string;
            /**
             * The retry hint, when the provider reported one.
             */
            retry_after_ms?: string | null;
            type: 'model';
          }
        | {
            /**
             * The normalized runtime error.
             */
            error:
              | {
                  /**
                   * Human-readable diagnostic message.
                   */
                  message: string;
                  type: 'internal';
                }
              | {
                  /**
                   * Human-readable diagnostic message.
                   */
                  message: string;
                  type: 'invalid_state';
                }
              | {
                  /**
                   * Human-readable diagnostic message.
                   */
                  message: string;
                  type: 'unsupported';
                }
              | {
                  type: 'missing_workflow_output';
                }
              | {
                  /**
                   * The consecutive malformed tool batches that ended the attempt.
                   */
                  batches: number;
                  type: 'malformed_tool_call_limit';
                }
              | {
                  /**
                   * Human-readable diagnostic message.
                   */
                  message: string;
                  type: 'durable_store';
                }
              | {
                  /**
                   * Human-readable diagnostic message.
                   */
                  message: string;
                  type: 'contract_violation';
                }
              | {
                  /**
                   * Human-readable diagnostic message.
                   */
                  message: string;
                  type: 'context_preparation_failed';
                }
              | {
                  /**
                   * Human-readable diagnostic message.
                   */
                  message: string;
                  type: 'context_compaction_failed';
                }
              | {
                  /**
                   * The policy's bounded rejection reason.
                   */
                  reason: string;
                  type: 'pre_step_rejected';
                }
              | {
                  /**
                   * Human-readable diagnostic message.
                   */
                  message: string;
                  type: 'pre_step_policy_failed';
                }
              | {
                  /**
                   * Human-readable diagnostic message.
                   */
                  message: string;
                  type: 'tool_result_observation_failed';
                }
              | {
                  /**
                   * The bounded recovery diagnostic: which durable evidence settled
                   * the attempt and what remained indeterminate.
                   */
                  message: string;
                  type: 'restart_interrupted';
                }
              | {
                  /**
                   * Human-readable diagnostic message.
                   */
                  message: string;
                  type: 'deferred_context_rejected';
                };
            type: 'runtime';
          };
      /**
       * The normalized diagnostic exceeds its finite inline preview.
       */
      error_deferred?: boolean;
      /**
       * Normalized diagnostic source; never a raw provider error.
       */
      error_source?: JournalFieldRef | null;
      type: 'failed';
    };
/**
 * Why a model generation finished.
 *
 * Finish reasons are semantic outcomes, not raw provider strings. When a
 * provider returns a reason the runtime cannot normalize, it is preserved in
 * [`ModelFinishReason::Other`] rather than collapsing the entire model into
 * arbitrary strings.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelFinishReason".
 */
export type ModelFinishReason =
  | {
      type: 'stop';
    }
  | {
      type: 'tool_calls';
    }
  | {
      type: 'length';
    }
  | {
      type: 'content_filter';
    }
  | {
      type: 'refusal';
    }
  | {
      /**
       * The original provider reason, preserved for diagnostics.
       */
      reason: string;
      type: 'other';
    };
/**
 * Which attempt execution limit was exceeded.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AttemptLimit".
 */
export type AttemptLimit = 'max_turns' | 'max_tool_calls' | 'max_runtime_seconds';
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentState".
 */
export type AgentState = ('admitting' | 'active' | 'stopping' | 'inactive') | 'unavailable';
/**
 * What the child is observably doing right now.
 *
 * Every variant derives from an objective child runtime transition; there
 * is deliberately no idle/quiescent variant beyond the neutral
 * `AwaitingActivity` (see the module documentation).
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SubagentActivity".
 */
export type SubagentActivity =
  | {
      type: 'awaiting_activity';
    }
  | {
      /**
       * Identifies one actual provider-neutral model request.
       *
       * A request identity is distinct from an attempt, turn, retry ordinal,
       * and Event Journal sequence. Primary requests derive the `request:`
       * namespace from immutable [`RequestIdentity`](crate::model::snapshot::RequestIdentity).
       * Auxiliary requests allocate the separate `req_` `UUIDv7` namespace with
       * [`RequestId::generate_auxiliary`]. Each physical retry is a distinct
       * request. Identity alone grants no execution permission.
       */
      request_id: string;
      /**
       * The retry ordinal of THIS request: 0 for a first attempt, `n`
       * for the request the nth scheduled retry armed.
       */
      retry: number;
      type: 'model';
    }
  | {
      /**
       * The scheduled retry ordinal.
       */
      retry: number;
      type: 'retrying_model';
    }
  | {
      active: number;
      representative?: SubagentToolRepresentative | null;
      type: 'tool_group';
    }
  | {
      type: 'compacting';
    }
  | {
      /**
       * What the child waits on.
       */
      on:
        | {
            type: 'review';
          }
        | {
            /**
             * The tool awaiting approval.
             */
            tool_id?: ToolId | null;
            type: 'approval';
          }
        | {
            type: 'questionnaire';
          };
      type: 'waiting';
    };
/**
 * Why the child is blocked on a native interaction.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SubagentWaitReason".
 */
export type SubagentWaitReason =
  | {
      type: 'review';
    }
  | {
      /**
       * The tool awaiting approval.
       */
      tool_id?: ToolId | null;
      type: 'approval';
    }
  | {
      type: 'questionnaire';
    };
/**
 * Who owns one execution of a tool.
 *
 * This axis decides ownership and settlement, never batch scheduling:
 *
 * - `ForegroundOnly` — every invocation settles before the current agent
 *   attempt may continue past that tool result. The execution is
 *   attempt-owned and observable attempt cancellation physically reaches
 *   it.
 * - `BackgroundOnly` — every invocation is detached from the current
 *   attempt after successful background dispatch; the conversation owns the
 *   execution.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolExecutionPolicy".
 */
export type ToolExecutionPolicy = 'foreground_only' | 'background_only';
/**
 * Whether the runtime may automatically re-execute a tool after a crash.
 *
 * `Never` is the safe default. After a crash the runtime must never blindly
 * replay a tool whose external completion state is unknown: it records an
 * `OutcomeUnknown` result and lets the model decide the next action.
 * Automatic replay is allowed only for tools that explicitly declare
 * themselves idempotent. `Idempotent` is metadata for the future #12
 * recovery policy, not permission to invent replay behavior in M8.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolReplayPolicy".
 */
export type ToolReplayPolicy = 'never' | 'idempotent';
/**
 * A monotonic revision counter for the capability set observed by an attempt.
 *
 * A running attempt snapshots one immutable `CapabilityRevision` when it
 * starts and keeps it for its entire lifetime. The revision is a counter,
 * not a provider-specific string: every capability mutation atomically swaps
 * the whole capability set and increments the revision.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CapabilityRevision".
 */
export type CapabilityRevision = string;
/**
 * Identifies a skill bound to the runtime.
 *
 * M6 makes the standard Agent Skills `name` the logical skill identity:
 * a `SkillId` is the discovered skill name, not an externally
 * assigned opaque string.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SkillId".
 */
export type SkillId = string;
/**
 * Identifies an immutable skill version.
 *
 * SHA-256 of the normalized validated frontmatter definition, under
 * `rustx-skill-definition-v1`, rendered as `sha256:<64 lowercase hex>`.
 * Bodies, assets, host paths and provenance do not enter this digest.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SkillVersionId".
 */
export type SkillVersionId = string;
/**
 * The client-visible identity of one optional capability source (Issue
 * #81).
 *
 * Native tools never appear here: their construction is part of the core
 * runtime and remains fatal at composition.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CapabilitySourceDescriptor".
 */
export type CapabilitySourceDescriptor =
  | {
      package: string;
      type: 'managed_python';
    }
  | {
      /**
       * Identifies an MCP server bound to the runtime.
       */
      server_id: string;
      type: 'mcp';
    };
/**
 * The client-visible availability of one optional capability source.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CapabilitySourceStateView".
 */
export type CapabilitySourceStateView =
  | {
      type: 'unprepared';
    }
  | {
      type: 'ready';
    }
  | {
      type: 'unavailable';
    };
/**
 * Shared Auxiliary Model policy for Summary, Title, Classification, and BTW.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliaryModelPolicy".
 */
export type AuxiliaryModelPolicy =
  | {
      /**
       * Profile strategy for the Session primary model.
       */
      profile?:
        | {
            mode: 'lowest';
          }
        | {
            mode: 'model_default';
          }
        | {
            /**
             * The identity of one Model Profile declared by a model.
             *
             * The runtime assigns no meaning to the name: `fast`, `precise`, `creative`,
             * `thinking-32k`, and `deep` are all just names whose behaviour is exactly
             * the profile's output default and
             * `request_params`.
             */
            id: string;
            mode: 'explicit';
          };
      /**
       * Auxiliary request-parameter overrides; never inherit Session overrides.
       */
      request_params?: {
        [k: string]: unknown;
      };
      /**
       * Auxiliary output-budget override.
       */
      max_output_tokens?: number | null;
      mode: 'session';
    }
  | {
      /**
       * The catalog model reference.
       */
      model: string;
      /**
       * Profile strategy for that model.
       */
      profile?:
        | {
            mode: 'lowest';
          }
        | {
            mode: 'model_default';
          }
        | {
            /**
             * The identity of one Model Profile declared by a model.
             *
             * The runtime assigns no meaning to the name: `fast`, `precise`, `creative`,
             * `thinking-32k`, and `deep` are all just names whose behaviour is exactly
             * the profile's output default and
             * `request_params`.
             */
            id: string;
            mode: 'explicit';
          };
      /**
       * Explicit auxiliary request-parameter overrides.
       */
      request_params?: {
        [k: string]: unknown;
      };
      /**
       * Explicit auxiliary output-budget override.
       */
      max_output_tokens?: number | null;
      mode: 'explicit';
    };
/**
 * Profile strategy for Auxiliary consumers, typed separately from a Profile ID.
 *
 * A real Profile named `lowest` remains addressable through [`Self::Explicit`];
 * the strategy name never collides with an authored Profile identity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliaryProfileSelection".
 */
export type AuxiliaryProfileSelection =
  | {
      mode: 'lowest';
    }
  | {
      mode: 'model_default';
    }
  | {
      /**
       * The identity of one Model Profile declared by a model.
       *
       * The runtime assigns no meaning to the name: `fast`, `precise`, `creative`,
       * `thinking-32k`, and `deep` are all just names whose behaviour is exactly
       * the profile's output default and
       * `request_params`.
       */
      id: string;
      mode: 'explicit';
    };
/**
 * The terminal outcome delivered to the semantic waiter.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InteractionOutcome".
 */
export type InteractionOutcome =
  | {
      kind: ToolDeadlineKind;
      type: 'deadline_expired';
    }
  | {
      /**
       * The accepted response.
       */
      response:
        | {
            response: ReviewResponse;
            type: 'review';
          }
        | {
            /**
             * The finite approval decision.  It has no tool arguments.
             */
            decision:
              | {
                  type: 'allow';
                }
              | {
                  /**
                   * A bounded client-facing reason.
                   */
                  reason: string;
                  type: 'deny';
                };
            type: 'approval';
          }
        | {
            /**
             * A submitted answer set or explicit decline.
             */
            response:
              | {
                  type: 'submitted';
                  value: QuestionnaireSubmission2;
                }
              | {
                  type: 'declined';
                };
            type: 'questionnaire';
          };
      type: 'responded';
    }
  | {
      /**
       * Why an operation was cancelled.
       */
      reason:
        | 'user_requested'
        | 'runtime_shutdown'
        | 'parent_cancelled'
        | 'subagent_execution_deadline_exceeded';
      type: 'cancelled';
    };
/**
 * Whether the native compiler admits the candidate's structure.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowStructure".
 */
export type WorkflowStructure =
  | {
      outputs: {
        [k: string]: unknown;
      };
      status: 'valid';
    }
  | {
      diagnostic: WorkflowDiagnostic;
      status: 'invalid';
    };
/**
 * Dependency admission of a structurally valid candidate in one explicit
 * Workspace composition.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowDependencies".
 */
export type WorkflowDependencies =
  | {
      status: 'not_checked';
    }
  | {
      context: string;
      status: 'admitted';
    }
  | {
      context: string;
      model_nodes: string[];
      status: 'requires_attempt';
    }
  | {
      context: string;
      diagnostics: WorkflowAdmissionDiagnostic[];
      status: 'blocked';
    }
  | {
      context: string;
      reason: string;
      status: 'unavailable';
    };
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelPolicyInspection".
 */
export type ModelPolicyInspection =
  | {
      mode: 'session';
    }
  | {
      model: ModelRef;
      profile?: ModelProfileId | null;
      max_output_tokens?: number | null;
      mode: 'explicit';
    };

export interface ProtocolTypes {
  message: ProtocolMessage;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolCatalogCursor".
 */
export interface ToolCatalogCursor {
  version: string;
  offset: number;
  /**
   * @minItems 32
   * @maxItems 32
   */
  domain: [
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number
  ];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ExecParams".
 */
export interface ExecParams {
  /**
   * The Session whose admitted Execution Client owns the process.
   */
  sessionId: string;
  /**
   * @minItems 1
   * @maxItems 256
   */
  command: [string, ...string[]];
  cwd: string;
  env?: {
    [k: string]: string | null;
  };
  processId?: string | null;
  tty?: boolean;
  streamStdin?: boolean;
  streamStdoutStderr?: boolean;
  outputBytesCap?: number | null;
  timeout_seconds?: number | null;
  size?: TerminalSize | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TerminalSize".
 */
export interface TerminalSize {
  rows: number;
  cols: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WriteParams".
 */
export interface WriteParams {
  processId: string;
  deltaBase64?: string | null;
  closeStdin?: boolean;
}
/**
 * Every attached operation addresses all routing domains explicitly.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AttachmentTarget".
 */
export interface AttachmentTarget {
  session_id: SessionId;
  conversation_id: ConversationId;
  runtime_incarnation: RuntimeIncarnationId;
  attachment_id: AttachmentId;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientToolOccurrence".
 */
export interface RuntimeClientToolOccurrence {
  locator: CanonicalContentLocator;
  block_index: ContentBlockIndex;
}
/**
 * Ordered Hosted declarations, identified by a digest of their JSON records.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HostCatalog".
 */
export interface HostCatalog {
  count: number;
  revision: string;
}
/**
 * Immutable declarations owned by native Session-node metadata. Omitted
 * namespaces are unqualified; explicit namespaces are nonempty.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HostToolDefinition".
 */
export interface HostToolDefinition {
  namespace?: string | null;
  name: string;
  description: string;
  inputSchema: unknown;
  outputSchema?: unknown;
  /**
   * Source-default three-mode permission object (Issue #544).
   */
  permissions?: ResourcePermissionSet | null;
}
/**
 * Complete three-mode permission object for one resource or exact tool.
 *
 * An authored object must supply all three entries. Omission of the whole
 * object inherits the winning source default or product defaults.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ResourcePermissionSet".
 */
export interface ResourcePermissionSet {
  /**
   * Plan-mode override.
   */
  plan: 'default' | 'allow' | 'ask' | 'deny';
  /**
   * Automatic-mode override.
   */
  automatic: 'default' | 'allow' | 'ask' | 'deny';
  /**
   * Full Access-mode override.
   */
  full_access: 'default' | 'allow' | 'ask' | 'deny';
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ClassificationSubmission".
 */
export interface ClassificationSubmission {
  correlation: CorrelationId;
  input: ClassificationInput;
  labels: string[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BtwSubmission".
 */
export interface BtwSubmission {
  correlation: CorrelationId;
  question: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ArtifactContinuation".
 */
export interface ArtifactContinuation {
  version: string;
  offset: string;
  download_name?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "UploadMetadata".
 */
export interface UploadMetadata {
  name: string;
  size: number;
}
/**
 * Runtime-owned identity, independent of model `ToolCall` text.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowRunId".
 */
export interface WorkflowRunId {
  /**
   * Owning conversation.
   */
  conversation_id: string;
  /**
   * Real Tool or durable Scheduled origin, unique across recovery.
   */
  origin:
    | {
        attempt_id: AttemptId;
        occurrence?: ToolCallOccurrenceRef | null;
        type: 'tool';
      }
    | {
        attempt_id: AttemptId;
        parent: ToolCallOccurrenceRef;
        child_sequence: number;
        type: 'programmatic';
      }
    | {
        start_id: ScheduledWorkflowStartId;
        type: 'scheduled';
      };
  /**
   * WorkflowRuntime-owned invocation ordinal, allocated at run admission.
   */
  invocation: string;
}
/**
 * Exact rustX canonical ownership of a Tool call, independent of provider IDs.
 * Message identity is remapped by lineage; the canonical content position stays fixed.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolCallOccurrenceRef".
 */
export interface ToolCallOccurrenceRef {
  /**
   * Identifies a committed canonical message block.
   */
  assistant_message_id: string;
  /**
   * A stable index identifying one content block within the ordered content
   * list of the canonical message being assembled.
   *
   * Streaming facts (text deltas, reasoning deltas, provider continuation
   * state, tool-call content) reference the block they belong to by this
   * index, so interleaved and multiple blocks remain unambiguous without
   * exposing any provider-specific block id type.
   */
  block_index: number;
}
/**
 * Native occurrence identity owns navigation; optional inline IDs are checks.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceToolLocator".
 */
export interface TraceToolLocator {
  occurrence: RuntimeClientToolOccurrence;
  call_id?: ToolCallId | null;
  tool_id?: ToolId | null;
}
/**
 * Native bounds resolved within a read transaction.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ConversationReadCut".
 */
export interface ConversationReadCut {
  conversation_id: ConversationId;
  through: string;
  journal: string;
  transcript: string;
  /**
   * Advances on every edit/removal/adoption of a mutable pending transcript body.
   */
  mutation_revision: string;
  /**
   * Immutable canonical Ledger frontier at this same native transaction cut.
   */
  ledger_through: string;
  /**
   * Native model-context structure revision, separate from canonical history.
   */
  surface_revision: string;
  /**
   * Actual retained transcript count, distinct from its positional frontier.
   */
  transcript_total: string;
  /**
   * Native acceptance frontier, including pending Context without transcript positions.
   */
  pending_through: string;
  /**
   * Exact pending count at this cut, separate from transcript collection size.
   */
  pending_total: string;
}
/**
 * Origin survives lineage copying; ordinal never participates in identity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ConversationTurnId".
 */
export interface ConversationTurnId {
  conversation_id: ConversationId;
  attempt_id: AttemptId;
}
/**
 * The authoritative mutable model configuration of one conversation
 * session.
 *
 * This one type is the session's state, the `model_get` result, and the
 * `model_set` parameter: an update is a whole-state replacement, never an
 * ambiguous JSON patch.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionModelConfig".
 */
export interface SessionModelConfig {
  /**
   * The selected catalog model.
   */
  model: string;
  /**
   * The selected Model Profile; the model's `default_profile` is used
   * when absent.
   */
  profile?: ModelProfileId | null;
  /**
   * The session request-parameter overrides.
   */
  requestParams?: {
    [k: string]: unknown;
  };
  /**
   * The session output-budget override; the selected profile's default,
   * else the model's hard maximum, is used when absent.
   */
  maxOutputTokens?: number | null;
  /**
   * Shared Auxiliary Model policy for every Auxiliary consumer.
   */
  auxiliary?:
    | {
        /**
         * Profile strategy for the Session primary model.
         */
        profile?:
          | {
              mode: 'lowest';
            }
          | {
              mode: 'model_default';
            }
          | {
              /**
               * The identity of one Model Profile declared by a model.
               *
               * The runtime assigns no meaning to the name: `fast`, `precise`, `creative`,
               * `thinking-32k`, and `deep` are all just names whose behaviour is exactly
               * the profile's output default and
               * `request_params`.
               */
              id: string;
              mode: 'explicit';
            };
        /**
         * Auxiliary request-parameter overrides; never inherit Session overrides.
         */
        request_params?: {
          [k: string]: unknown;
        };
        /**
         * Auxiliary output-budget override.
         */
        max_output_tokens?: number | null;
        mode: 'session';
      }
    | {
        /**
         * The catalog model reference.
         */
        model: string;
        /**
         * Profile strategy for that model.
         */
        profile?:
          | {
              mode: 'lowest';
            }
          | {
              mode: 'model_default';
            }
          | {
              /**
               * The identity of one Model Profile declared by a model.
               *
               * The runtime assigns no meaning to the name: `fast`, `precise`, `creative`,
               * `thinking-32k`, and `deep` are all just names whose behaviour is exactly
               * the profile's output default and
               * `request_params`.
               */
              id: string;
              mode: 'explicit';
            };
        /**
         * Explicit auxiliary request-parameter overrides.
         */
        request_params?: {
          [k: string]: unknown;
        };
        /**
         * Explicit auxiliary output-budget override.
         */
        max_output_tokens?: number | null;
        mode: 'explicit';
      };
}
/**
 * A native catalog choice at the exact resource generation the client read.
 * Choosing defaults replaces the Session configuration; it never patches old overrides.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CatalogModelSelection".
 */
export interface CatalogModelSelection {
  binding_revision: string;
  model_position: number;
  profile_position?: number | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduleCatalogCursor".
 */
export interface ScheduleCatalogCursor {
  offset: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduleCommand".
 */
export interface ScheduleCommand {
  command_id: string;
  mutation: ScheduleMutation;
}
/**
 * Exact observation required by every mutation of an existing Goal.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "GoalRef".
 */
export interface GoalRef {
  id: string;
  revision: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentObservationCursor".
 */
export interface AgentObservationCursor {
  agent_id: AgentId;
  conversation_id: ConversationId;
  activation_id: SubagentId;
  cursor: RuntimeClientCursor;
}
/**
 * A server-issued capability, scoped to exactly one Session.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "UploadReceipt".
 */
export interface UploadReceipt {
  session_id: SessionId;
  batch_id: string;
  token: string;
  name: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InitializeParams".
 */
export interface InitializeParams {
  protocol_version: number;
  client: ClientIdentity;
  presentation: PresentationCapabilities;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ClientIdentity".
 */
export interface ClientIdentity {
  name: string;
  version: string;
}
/**
 * Rendering hints never confer execution or interaction authority.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PresentationCapabilities".
 */
export interface PresentationCapabilities {
  images: boolean;
  questionnaires: boolean;
  reviews: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "FleetCommand".
 */
export interface FleetCommand {
  command_id: string;
  action: FleetAction;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BoardFile".
 */
export interface BoardFile {
  path: string;
  description?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionSearchMessagesParams".
 */
export interface SessionSearchMessagesParams {
  query: string;
  include_tools?: boolean;
  limit?: number | null;
  cursor?: string | null;
}
/**
 * Deliberate Session-owned intent. Effective configuration is never persisted.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionPersistentState".
 */
export interface SessionPersistentState {
  cwd: string;
  /**
   * Session-authored configuration above the Workspace and User layers.
   */
  session_config?: SessionConfigContent | null;
  /**
   * Complete definitions owned by this Session.
   */
  session_resources?: SessionResources | null;
  /**
   * Explicit initial selection. Omission delegates to the native configuration
   * owner at creation; clients must not copy a projected default into this field.
   */
  model?: SessionModelConfig | null;
}
/**
 * Complete Session-authored definitions keyed by their resource identity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionResources".
 */
export interface SessionResources {
  agents?: {
    [k: string]: string;
  };
  workflows?: {
    [k: string]: string;
  };
  mcp?: {
    [k: string]: string;
  };
  plugins?: {
    [k: string]: SessionPluginOverride;
  };
}
/**
 * A persisted source and release selection. Reload generations belong to the installation.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginPin".
 */
export interface PluginPin {
  source: PluginSourceId;
  name: string;
  release: PluginRelease;
}
/**
 * Stable physical source identity, independent of manifest metadata and Sessions.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginSourceId".
 */
export interface PluginSourceId {
  scope: PluginSourceScope;
  authority: string;
  binding: PluginBindingKey;
}
/**
 * Reference either input independently when creating a Session.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionInputReferences".
 */
export interface SessionInputReferences {
  /**
   * Consume a connection-owned upload instead of inline or saved resources.
   */
  resource_upload?: string | null;
  /**
   * Source of the initial Session config.
   */
  session_config?: SessionInputReference | null;
  /**
   * Source of the initial Session resource declarations.
   */
  session_resources?: SessionInputReference | null;
}
/**
 * An exact revision of existing Session-owned input for the same Workspace.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionInputReference".
 */
export interface SessionInputReference {
  /**
   * Existing Session supplying the saved input.
   */
  session_id: string;
  /**
   * Exact revision observed by the caller.
   */
  revision: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CheckpointReadCut".
 */
export interface CheckpointReadCut {
  canonical_foreground?: CanonicalForegroundReadCut | null;
  conversation_id: ConversationId;
  activation_id?: SubagentId | null;
  revision: string;
  through: string;
  /**
   * Immutable durable descriptor frontier captured with this display cut.
   */
  source_cut?: ObservationReadCut | null;
  domain_revisions: {
    [k: string]: string;
  };
  collection_cuts: {
    [k: string]: ObservationCollectionCut;
  };
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CanonicalForegroundReadCut".
 */
export interface CanonicalForegroundReadCut {
  locator: CanonicalContentLocator;
  total: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ObservationReadCut".
 */
export interface ObservationReadCut {
  read: ConversationReadCut;
  ledger_through: string;
  transcript_total: string;
  surface_revision: SurfaceRevision;
  inherited_through: TranscriptCursor;
}
/**
 * One native collection owner's synchronized observation frontier.
 * It carries no execution authority and is independent of client cursors.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ObservationCollectionCut".
 */
export interface ObservationCollectionCut {
  generation: string;
  total: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ContentRef".
 */
export interface ContentRef {
  conversation_id: ConversationId;
  source: ContentSource;
  representation: ContentRepresentation;
  /**
   * Immutable sources use revision 1. For `LivePublicationPrefix` this is
   * the committed frame sequence plus one, with exact H verified against
   * the retained staging frontier index and projection release cut.
   */
  content_revision: number;
  readable_end: number;
}
/**
 * One concrete node visit in an owning block instance.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowNodeInstance".
 */
export interface WorkflowNodeInstance {
  block: WorkflowBlockInstance;
  node: string;
  visit: number;
}
/**
 * A concrete block instance. Root starts at zero; each Loop appends its one-based iteration.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowBlockInstance".
 */
export interface WorkflowBlockInstance {
  run: WorkflowRunId;
  definition: WorkflowDefinitionPath;
  invocations: number[];
}
/**
 * Static source location; never a concrete execution authority.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowDefinitionPath".
 */
export interface WorkflowDefinitionPath {
  workflow_id: WorkflowId;
  /**
   * Pairs of Loop owner node and the fixed child key `body`; empty for root.
   */
  blocks: string[];
}
/**
 * An immutable read ends at the final entry of the published transaction.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EntryReadCut".
 */
export interface EntryReadCut {
  conversation_id: ConversationId;
  through: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionNodeValueRef".
 */
export interface SessionNodeValueRef {
  session_id: SessionId;
  node_id: SessionNodeId;
  ordinal: string;
  field: SessionNodeValueField;
  readable_end: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EditorLocator".
 */
export interface EditorLocator {
  session_id: SessionId;
  node_id: SessionNodeId;
  source_session: SessionId;
  source_node: SessionNodeId;
  source_surface_revision: SurfaceRevision;
}
/**
 * Exact durable pending occurrence and compare-and-set revision.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PendingInboundRef".
 */
export interface PendingInboundRef {
  /**
   * Durable sequence; never reused.
   */
  sequence: string;
  /**
   * Expected native content revision.
   */
  revision: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EffectiveFieldRef".
 */
export interface EffectiveFieldRef {
  revision: string;
  field: EffectiveFieldName;
  item_index?: number | null;
  byte_length: number;
}
/**
 * Both source revisions shown to the user when they requested a test.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelProbeSource".
 */
export interface ModelProbeSource {
  user_revision: string;
  workspace_revision?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HookRule".
 */
export interface HookRule {
  enabled?: boolean;
  id: string;
  phase: HookPhase;
  handler: HookHandler;
  deadline_seconds: string;
  tool_id?: ToolId | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkspaceHookGrant".
 */
export interface WorkspaceHookGrant {
  workspace: string;
  rule_id: string;
  execution_digest: string;
  tool_contract_digest?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceFieldRef".
 */
export interface SourceFieldRef {
  revision: string;
  field: SourceFieldName;
  item_index?: number | null;
  byte_length: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowDocumentRef".
 */
export interface WorkflowDocumentRef {
  id: string;
  byte_length: number;
  sha256: string;
}
/**
 * Read-only derived report; it is never a candidate/source capability.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowCheckReportRef".
 */
export interface WorkflowCheckReportRef {
  report_id: string;
  byte_length: number;
  sha256: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowToolCatalogCursor".
 */
export interface WorkflowToolCatalogCursor {
  offset: number;
  version: string;
  domain: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowAnalysisQuery".
 */
export interface WorkflowAnalysisQuery {
  consumer: WorkflowConsumerAddress;
  search?: string;
  /**
   * An existing/manual reference to classify even if it is absent from the
   * declaration catalog. This never creates fallback or indexing semantics.
   */
  reference?: string[] | null;
  limit: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowConsumerAddress".
 */
export interface WorkflowConsumerAddress {
  address: WorkflowNodeAddress;
  field: WorkflowConsumerField;
  path?: WorkflowExpressionStep[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowNodeAddress".
 */
export interface WorkflowNodeAddress {
  block: WorkflowBlockStep[];
  node: string;
}
/**
 * Structured lexical address of a Loop or Iteration body.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowBlockStep".
 */
export interface WorkflowBlockStep {
  node: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginList".
 */
export interface PluginList {
  target: PluginListTarget;
  cursor?: string | null;
  limit: number;
  binding?: PluginBindingKey | null;
  section?: PluginSection | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginRefresh".
 */
export interface PluginRefresh {
  target: PluginListTarget;
  binding: PluginBindingKey;
  expected_revision: string;
  force: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "McpWrite".
 */
export interface McpWrite {
  bearer_token?: string | null;
  definition: McpAuthoring;
  retained_env?: string[];
  retained_headers?: string[];
}
/**
 * Secret-field presence is retained even for empty tables, so project authority
 * cannot be widened by replacing an authored empty table with a default map.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "McpAuthoring".
 */
export interface McpAuthoring {
  /**
   * Workspace restriction on an existing personal service.
   */
  inherit?: boolean;
  /**
   * Raw ordinary method names. An empty set reserves the service for independent uses.
   */
  selection?: string[] | null;
  /**
   * Allow MCP resource operations and application reads.
   */
  resources?: boolean;
  /**
   * Suspend every operation on this service.
   */
  paused?: boolean;
  /**
   * HTTP authentication. Never contains a raw credential.
   */
  auth?: McpAuth | null;
  description?: string | null;
  sensitive_env?: {
    [k: string]: EnvironmentReference;
  } | null;
  sensitive_headers?: {
    [k: string]: EnvironmentReference;
  } | null;
  type?: McpTransportType | null;
  url?: string | null;
  headers?: {
    [k: string]: string;
  };
  command?: string | null;
  args?: string[];
  env?: {
    [k: string]: string;
  };
  cwd?: string | null;
  permissions?: ResourcePermissionSet | null;
  tools?: {
    [k: string]: McpToolPermissionDocument;
  };
}
/**
 * Exact-tool permission override authored under one MCP server.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "McpToolPermissionDocument".
 */
export interface McpToolPermissionDocument {
  /**
   * Complete three-mode permission object for this exact tool.
   */
  permissions?: ResourcePermissionSet | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ProviderWrite".
 */
export interface ProviderWrite {
  display_name?: string | null;
  hidden?: boolean;
  icon?: string | null;
  protocol: ModelProtocol;
  base_url: string;
  credential: CredentialEdit;
}
/**
 * One authored Model. A Model declares either model-level `request_params`
 * or a nonempty `profiles` collection with a `default_profile`, never both.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Model".
 */
export interface Model {
  /**
   * Hide this entry from new model choices. Existing selections stay resolvable.
   */
  hidden?: boolean;
  provider: string;
  id: string;
  context_window: string;
  /**
   * The hard maximum output budget of every invocation of this Model.
   */
  max_output_tokens: number;
  capabilities: Capabilities;
  /**
   * Native request parameters of a Model without profiles. Presence is
   * retained: a Model with profiles must not declare it, even as `{}`.
   */
  request_params?: RequestParams | null;
  default_profile?: ModelProfileId | null;
  /**
   * Optional complete Profile order, from lower to higher declared reasoning strength.
   */
  reasoning_profile_order?: ModelProfileId[] | null;
  profiles?: {
    [k: string]: Profile;
  } | null;
  compat?: Compat;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Capabilities".
 */
export interface Capabilities {
  /**
   * Per-request limits for this provider and model, after PNG conversion.
   */
  image_budget?: ImageRequestBudget | null;
  input_modalities: Modality[];
  output_modalities: Modality[];
  /**
   * Verified native JSON Schema enforcement; never inferred from a model name.
   */
  json_schema_output?: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ImageRequestBudget".
 */
export interface ImageRequestBudget {
  max_images?: number;
  max_base64_bytes?: number;
  max_pixels?: string;
  max_tokens?: string;
}
/**
 * Opaque provider-native request parameters as a structured JSON object. Nested objects, arrays and null are preserved. Every number is exactly an IEEE 754 binary64 value (I-JSON); another, such as 9007199254740993, is refused. Runtime-protected wire keys are checked during model validation.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RequestParams".
 */
export interface RequestParams {
  [k: string]: unknown;
}
/**
 * One authored Model Profile: a complete, independent invocation preset.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Profile".
 */
export interface Profile {
  /**
   * Default output budget; at most the Model's `max_output_tokens`.
   */
  max_output_tokens?: number | null;
  request_params?: RequestParams;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Compat".
 */
export interface Compat {
  chat_max_tokens_field?: ChatMaxTokensField | null;
  chat_stream_usage?: ChatStreamUsage | null;
  chat_reasoning_replay?: ChatReasoningReplay | null;
  chat_tool_protocol?: ChatToolProtocol | null;
  responses_storage?: ResponsesStorageMode | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelLayer".
 */
export interface ModelLayer {
  model?: ModelRef | null;
  /**
   * The selected Model Profile; the Model's `default_profile` when omitted.
   */
  profile?: ModelProfileId | null;
  request_params?: RequestParams | null;
  max_output_tokens?: ModelOutput | null;
  auxiliary?: AuxiliaryModelAuthoring | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginPackageLayer".
 */
export interface PluginPackageLayer {
  /**
   * Omitted for Workspace exclusions on an inherited User binding.
   */
  enabled?: boolean | null;
  disabled_resources?: string[];
  reference?: PluginSourceSelector | null;
  mcp?: {
    [k: string]: PluginMcpPolicy;
  };
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginSourceSelector".
 */
export interface PluginSourceSelector {
  scope: PluginSourceScope;
  binding: PluginBindingKey;
  authority?: string | null;
  version?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginMcpPolicy".
 */
export interface PluginMcpPolicy {
  /**
   * Raw ordinary method names. An empty set reserves the service for independent uses.
   */
  selection?: string[] | null;
  /**
   * Allow MCP resource operations and application reads.
   */
  resources?: boolean;
  permissions?: ResourcePermissionSet | null;
  tools?: {
    [k: string]: PluginToolPolicy;
  };
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginToolPolicy".
 */
export interface PluginToolPolicy {
  permissions: ResourcePermissionSet;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TimePreference".
 */
export interface TimePreference {
  enabled?: boolean;
  timezone?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TimeoutLayer".
 */
export interface TimeoutLayer {
  response_start_timeout_seconds?: string | null;
  stream_idle_timeout_seconds?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolDeadlineLayer".
 */
export interface ToolDeadlineLayer {
  hard_deadline_seconds?: string | null;
  idle_liveness_seconds?: IdleLiveness | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SubagentsLayer".
 */
export interface SubagentsLayer {
  max_concurrent?: number | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AppServerPolicy".
 */
export interface AppServerPolicy {
  /**
   * Instance-wide native roots for standalone commands and filesystem RPCs.
   * Empty denies these operations. Only User/Host configuration owns grants.
   *
   * @maxItems 32
   */
  environment_roots?: string[];
  /**
   * Optional explicit cap on concurrently resident runtimes (`Loading`,
   * `Loaded`, `Unloading`, and reserved creations). `None` leaves residency
   * uncapped while idle reaping and host/transport limits continue to apply.
   */
  max_resident_runtimes?: number | null;
  max_connections?: number;
  max_external_attachments?: number;
  idle_grace_seconds?: number;
  shutdown_deadline_seconds?: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "NamedAgentProfileDocument".
 */
export interface NamedAgentProfileDocument {
  name?: string;
  description: string;
  instructions: string;
  capabilities?: RoleCapability[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SkillDisplayWrite".
 */
export interface SkillDisplayWrite {
  display_name?: string | null;
  short_description?: string | null;
  icon_small?: string | null;
  icon_large?: string | null;
  icon?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SkillIconUpload".
 */
export interface SkillIconUpload {
  media_type: SkillIconMediaType;
  data_base64: string;
}
/**
 * How people see the Workflow in the library and editor. Never part of the
 * program: models only read the definition's own `description`.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowDisplay".
 */
export interface WorkflowDisplay {
  /**
   * The human name; the file id remains the native identity.
   */
  title: string;
  description?: string | null;
  /**
   * An Iconify icon name, `<prefix>:<name>` (e.g. `lucide:workflow`).
   */
  icon?: string | null;
}
/**
 * One binding edit in the Session settings transaction. A null value restores inheritance.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionPluginEdit".
 */
export interface SessionPluginEdit {
  binding: PluginBindingKey;
  value?: SessionPluginOverride | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionSettingsRef".
 */
export interface SessionSettingsRef {
  revision: string;
  byte_length: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionApplicationRef".
 */
export interface SessionApplicationRef {
  version: string;
  revision: string;
  byte_length: number;
}
/**
 * `item/tool/result/begin`: fixes the result metadata before the first page.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HostUploadBeginParams".
 */
export interface HostUploadBeginParams {
  candidate: HostUploadCandidate;
  /**
   * The tool result's success flag, fixed at begin.
   */
  success: boolean;
  /**
   * Number of items across all pages.
   */
  count: number;
  /**
   * Total raw bytes across all items.
   */
  total: string;
}
/**
 * The candidate being begun.
 */
export interface HostUploadCandidate {
  /**
   * The Server callback incarnation that issued the original request.
   */
  callbackIncarnation: string;
  /**
   * Integer request IDs use the JavaScript safe-integer range at admission.
   */
  requestId: string | number;
  /**
   * The conversation the tool call belongs to.
   */
  threadId: string;
  /**
   * Identifies one attempt to execute an agent manifest.
   */
  turnId: string;
  /**
   * Provider/model-issued opaque correlation string, scoped to a request/publication.
   * Not a rustX global identity: canonical ownership uses `ToolCallOccurrenceRef`.
   */
  callId: string;
  /**
   * The callback connection incarnation the request was delivered on.
   */
  connectionIncarnation: string;
  /**
   * The selected subscription the request was delivered to.
   */
  subscriptionIncarnation: string;
  /**
   * The upload identifier, unique per candidate.
   */
  uploadId: string;
}
/**
 * `item/tool/result/descriptors`: finish this page's bodies before the next page.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HostUploadDescriptorsParams".
 */
export interface HostUploadDescriptorsParams {
  candidate: HostUploadCandidate1;
  /**
   * Global zero-based index of the first item in this page.
   */
  offset: number;
  /**
   * Ordered descriptors for the next consecutive items.
   *
   * @minItems 1
   * @maxItems 1024
   */
  items: [HostUploadItem, ...HostUploadItem[]];
}
/**
 * The active upload.
 */
export interface HostUploadCandidate1 {
  /**
   * The Server callback incarnation that issued the original request.
   */
  callbackIncarnation: string;
  /**
   * Integer request IDs use the JavaScript safe-integer range at admission.
   */
  requestId: string | number;
  /**
   * The conversation the tool call belongs to.
   */
  threadId: string;
  /**
   * Identifies one attempt to execute an agent manifest.
   */
  turnId: string;
  /**
   * Provider/model-issued opaque correlation string, scoped to a request/publication.
   * Not a rustX global identity: canonical ownership uses `ToolCallOccurrenceRef`.
   */
  callId: string;
  /**
   * The callback connection incarnation the request was delivered on.
   */
  connectionIncarnation: string;
  /**
   * The selected subscription the request was delivered to.
   */
  subscriptionIncarnation: string;
  /**
   * The upload identifier, unique per candidate.
   */
  uploadId: string;
}
/**
 * One item descriptor: its type tag and declared byte length.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HostUploadItem".
 */
export interface HostUploadItem {
  /**
   * The item's type tag; only [`TYPE_TAG_INPUT_TEXT`] is defined.
   */
  typeTag: number;
  /**
   * The declared byte length of this item.
   */
  length: string;
}
/**
 * `item/tool/result/chunk`: one ordered, bounded chunk of one item.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HostUploadChunkParams".
 */
export interface HostUploadChunkParams {
  candidate: HostUploadCandidate2;
  /**
   * The current item's index.
   */
  itemIndex: number;
  /**
   * The strictly increasing chunk sequence, starting at `1`.
   */
  sequence: string;
  /**
   * The byte offset within the item.
   */
  offset: string;
  /**
   * The raw bytes, canonical padded base64, at most [`MAX_CHUNK_BYTES`].
   */
  dataBase64: string;
  /**
   * The SHA-256 of the decoded bytes.
   */
  sha256: string;
}
/**
 * The candidate the chunk feeds.
 */
export interface HostUploadCandidate2 {
  /**
   * The Server callback incarnation that issued the original request.
   */
  callbackIncarnation: string;
  /**
   * Integer request IDs use the JavaScript safe-integer range at admission.
   */
  requestId: string | number;
  /**
   * The conversation the tool call belongs to.
   */
  threadId: string;
  /**
   * Identifies one attempt to execute an agent manifest.
   */
  turnId: string;
  /**
   * Provider/model-issued opaque correlation string, scoped to a request/publication.
   * Not a rustX global identity: canonical ownership uses `ToolCallOccurrenceRef`.
   */
  callId: string;
  /**
   * The callback connection incarnation the request was delivered on.
   */
  connectionIncarnation: string;
  /**
   * The selected subscription the request was delivered to.
   */
  subscriptionIncarnation: string;
  /**
   * The upload identifier, unique per candidate.
   */
  uploadId: string;
}
/**
 * `item/tool/result/end`: echoes the begin metadata and closes the candidate.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HostUploadEndParams".
 */
export interface HostUploadEndParams {
  candidate: HostUploadCandidate3;
  /**
   * The success flag, which must equal the begin's.
   */
  success: boolean;
  /**
   * The item count, which must equal the begin's.
   */
  count: number;
  /**
   * The declared total length, which must equal the sum of the items.
   */
  total: string;
  /**
   * The result digest over the canonical layout.
   */
  digest: string;
}
/**
 * The candidate being ended.
 */
export interface HostUploadCandidate3 {
  /**
   * The Server callback incarnation that issued the original request.
   */
  callbackIncarnation: string;
  /**
   * Integer request IDs use the JavaScript safe-integer range at admission.
   */
  requestId: string | number;
  /**
   * The conversation the tool call belongs to.
   */
  threadId: string;
  /**
   * Identifies one attempt to execute an agent manifest.
   */
  turnId: string;
  /**
   * Provider/model-issued opaque correlation string, scoped to a request/publication.
   * Not a rustX global identity: canonical ownership uses `ToolCallOccurrenceRef`.
   */
  callId: string;
  /**
   * The callback connection incarnation the request was delivered on.
   */
  connectionIncarnation: string;
  /**
   * The selected subscription the request was delivered to.
   */
  subscriptionIncarnation: string;
  /**
   * The upload identifier, unique per candidate.
   */
  uploadId: string;
}
/**
 * `item/tool/result/abort`: retires the candidate without a result.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HostUploadAbortParams".
 */
export interface HostUploadAbortParams {
  candidate: HostUploadCandidate4;
}
/**
 * The candidate being aborted.
 */
export interface HostUploadCandidate4 {
  /**
   * The Server callback incarnation that issued the original request.
   */
  callbackIncarnation: string;
  /**
   * Integer request IDs use the JavaScript safe-integer range at admission.
   */
  requestId: string | number;
  /**
   * The conversation the tool call belongs to.
   */
  threadId: string;
  /**
   * Identifies one attempt to execute an agent manifest.
   */
  turnId: string;
  /**
   * Provider/model-issued opaque correlation string, scoped to a request/publication.
   * Not a rustX global identity: canonical ownership uses `ToolCallOccurrenceRef`.
   */
  callId: string;
  /**
   * The callback connection incarnation the request was delivered on.
   */
  connectionIncarnation: string;
  /**
   * The selected subscription the request was delivered to.
   */
  subscriptionIncarnation: string;
  /**
   * The upload identifier, unique per candidate.
   */
  uploadId: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Success".
 */
export interface Success {
  jsonrpc: JsonRpcVersion;
  id: AppServerRequestId;
  result: MethodResult;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "MessageSearchHit".
 */
export interface MessageSearchHit {
  session_id: SessionId;
  source_conversation_id: ConversationId;
  message_id: MessageId;
  ordinal: string;
  node_id: SessionNodeId;
  conversation_id: ConversationId;
  anchor_message_id: MessageId;
  tool_occurrence?: number | null;
  role: SearchMessageRole;
  timestamp: number;
  title: string;
  workspace: string;
  snippet: string;
  highlights: MessageSearchHighlight[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "MessageSearchHighlight".
 */
export interface MessageSearchHighlight {
  start: number;
  end: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PeerStatus".
 */
export interface PeerStatus {
  conversation_id: ConversationId;
  address: string;
  replies_only: boolean;
  peers: PeerContact[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PeerContact".
 */
export interface PeerContact {
  session_id: string;
  may: Access;
  source_session_id?: SessionId | null;
  source_conversation_id?: ConversationId | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PeerReceipt".
 */
export interface PeerReceipt {
  as: Kind;
  message_id: string;
  delivery: Delivery;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "FleetOutcome".
 */
export interface FleetOutcome {
  fleet_id: string;
  membership_id?: string | null;
  run_id?: string | null;
  message_id?: string | null;
  interruptions: Interruption[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Interruption".
 */
export interface Interruption {
  membership_id: string;
  attempt_id?: AttemptId | null;
  status: InterruptStatus;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ResourcePage".
 */
export interface ResourcePage {
  items: ResourceRow[];
  next?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ResourceRow".
 */
export interface ResourceRow {
  kind: ResourceKind;
  id: string;
  name: string;
  workspace_id?: string | null;
  origin?: SpawnOrigin | null;
  current_fleet_id?: string | null;
  blocked?: string | null;
  revision?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SpawnOrigin".
 */
export interface SpawnOrigin {
  id: string;
  operation_id: string;
  fleet_id: string;
  fleet_name: string;
  creator_id: string;
  creator_name: string;
  creator_session: SessionId;
  created_at_ms: string;
  template_id?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Fleet".
 */
export interface Fleet {
  revision: string;
  run_id?: string | null;
  closing: boolean;
  fleet_id: string;
  name: string;
  max_active_members: number;
  members: FleetMember[];
  edges: FleetEdge[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "FleetMember".
 */
export interface FleetMember {
  membership_id: string;
  session_id: SessionId;
  conversation_id: ConversationId;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "FleetEdge".
 */
export interface FleetEdge {
  source: string;
  target: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BoardPage".
 */
export interface BoardPage {
  posts: BoardPost[];
  before?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BoardPost".
 */
export interface BoardPost {
  fleet_id: string;
  fleet_name: string;
  run_id: string;
  message_id: string;
  sender: BoardSender;
  recipient_names: {
    [k: string]: string;
  };
  recipients: FleetMember[];
  body: string;
  files: BoardFile[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "FleetTask".
 */
export interface FleetTask {
  fleet_id: string;
  task_id: string;
  title: string;
  description: string;
  creator: string;
  assignee?: string | null;
  progress?: string | null;
  status: FleetTaskStatus;
  revision: number;
  created_at: number;
  updated_at: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "FleetCardResult".
 */
export interface FleetCardResult {
  peers: AgentCard[];
  next?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentCard".
 */
export interface AgentCard {
  revision: number;
  membership_id: string;
  session_id: SessionId;
  conversation_id: ConversationId;
  role: Role;
  name: string;
  claims: Claims;
  can_send: boolean;
  can_receive: boolean;
  status: NativeStatus;
  effective?: EffectiveFacts | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Claims".
 */
export interface Claims {
  duties?: string | null;
  supplemental?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EffectiveFacts".
 */
export interface EffectiveFacts {
  model?: string | null;
  reasoning_level?: string | null;
  mode: ExecutionPermissionMode;
  description?: string | null;
  skills: Capability[];
  workflows?: Capability[] | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Capability".
 */
export interface Capability {
  name: string;
  description: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SkillPage".
 */
export interface SkillPage {
  data: SkillDescriptor[];
  diagnostics: SkillDiagnostic[];
  diagnostics_truncated: boolean;
  next_offset?: number | null;
  revision: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SkillDescriptor".
 */
export interface SkillDescriptor {
  catalog: SkillCatalogEntry;
  provenance: SkillProvenance;
  metadata_revision: string;
  disable_model_invocation: boolean;
  enabled_by_default: boolean;
  paused?: boolean;
  pause_revision?: string | null;
  operation_revision?: string | null;
  display?: SkillDisplay | null;
}
/**
 * One model-visible Skill catalog entry: standard metadata plus the host
 * location of the primary instructions file.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SkillCatalogEntry".
 */
export interface SkillCatalogEntry {
  /**
   * The validated standard Skill name.
   */
  name: string;
  /**
   * The validated standard Skill description.
   */
  description: string;
  /**
   * The canonical absolute host path of the Skill instruction file. The
   * model passes it to Read, and resolves the Skill's own relative
   * references against its parent directory.
   */
  location: string;
}
/**
 * The provenance record of one effective Skill identity.
 *
 * This is generation/inspection metadata. It deliberately never enters the
 * model-facing catalog: a Skill's instructions are not improved by knowing
 * which root won it.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SkillProvenance".
 */
export interface SkillProvenance {
  /**
   * The effective logical Skill identity.
   */
  name: string;
  /**
   * The source that owns the effective package.
   */
  source: 'user' | 'workspace';
  /**
   * The effective package's `SKILL.md` location.
   */
  location: string;
  /**
   * Valid same-identity packages that lost the merge, in canonical order.
   */
  shadowed: ShadowedSkill[];
  /**
   * The Agent Plugins package that generated this identity, when one did.
   *
   * Plugin provenance sits beside the owning scope rather than replacing it:
   * the scope stays the physical authority, and this records which
   * whole-package binding produced the qualified runtime name.
   */
  plugin?: PluginProvenance | null;
}
/**
 * One valid package that a higher-precedence source shadowed.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ShadowedSkill".
 */
export interface ShadowedSkill {
  /**
   * The source whose package was shadowed.
   */
  source: 'user' | 'workspace';
  /**
   * The shadowed package's `SKILL.md` location.
   */
  location: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginProvenance".
 */
export interface PluginProvenance {
  binding: PluginBindingKey;
  reference: PluginRef;
}
/**
 * Exact release selection at an authorized source.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginRef".
 */
export interface PluginRef {
  source: PluginSourceId;
  name: string;
  release: PluginRelease;
  refresh?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SkillDisplay".
 */
export interface SkillDisplay {
  authored: SkillDisplayWrite;
  icon?: SkillDisplayIcon | null;
  /**
   * An exact write fence when this package has an editable sidecar.
   */
  revision?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SkillContent".
 */
export interface SkillContent {
  skill: SkillDescriptor;
  revision: string;
  kind: SkillContentKind;
  data_base64: string;
  next_offset?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ExecResult".
 */
export interface ExecResult {
  exitCode?: number | null;
  status: ExecStatus;
  stdoutBase64: string;
  stderrBase64: string;
  stdoutTruncated: boolean;
  stderrTruncated: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "FileChunk".
 */
export interface FileChunk {
  dataBase64: string;
  offset: string;
  nextOffset?: string | null;
  metadata: FileMetadata;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "FileMetadata".
 */
export interface FileMetadata {
  isDirectory: boolean;
  isFile: boolean;
  isSymlink: boolean;
  size: string;
  revision: string;
  identity: string;
  modifiedAtMs?: number | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "DirectoryPage".
 */
export interface DirectoryPage {
  entries: DirectoryEntry[];
  nextOffset?: number | null;
  revision: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "DirectoryEntry".
 */
export interface DirectoryEntry {
  fileName: string;
  metadata: FileMetadata;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Thread".
 */
export interface Thread {
  id: ConversationId;
  sessionId: SessionId;
  nodeId: SessionNodeId;
  name?: string | null;
  archived: boolean;
  dynamicTools: HostCatalog;
  status: ThreadStatus;
  statusRevision: string;
  runtimeIncarnation?: RuntimeIncarnationId | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ThreadSummary".
 */
export interface ThreadSummary {
  id: ConversationId;
  sessionId: SessionId;
  nodeId: SessionNodeId;
  name?: string | null;
  archived: boolean;
  status: ThreadStatus;
  statusRevision: string;
  runtimeIncarnation?: RuntimeIncarnationId | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ThreadStatusEntry".
 */
export interface ThreadStatusEntry {
  threadId: ConversationId;
  status: ThreadStatus;
  revision: string;
  runtimeIncarnation?: RuntimeIncarnationId | null;
}
/**
 * Durable acceptance evidence for a caller-owned input correlation. Lookup
 * never replays a submission and remains valid after adoption or removal.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InboundAcceptance".
 */
export interface InboundAcceptance {
  message_id: MessageId;
  inbound_sequence: InboundSequence;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduledWorkflowRecovery".
 */
export interface ScheduledWorkflowRecovery {
  start: ScheduledWorkflowHead;
  effects: ScheduledWorkflowEffect[];
  result?: unknown;
  next_effect_ordinal?: string | null;
  capacity_blocked: boolean;
  deletion_blocked: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduledWorkflowHead".
 */
export interface ScheduledWorkflowHead {
  id: ScheduledWorkflowStartId;
  run_id: WorkflowRunId;
  trigger_id: ScheduleTriggerId;
  binding: ScheduleBinding;
  accepted_at: string;
  state: ScheduledWorkflowState;
  cancellation_requested_at?: string | null;
  recovery_blocked?: string | null;
  native_quiescence_proven: boolean;
  result_digest?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduleTriggerId".
 */
export interface ScheduleTriggerId {
  schedule_id: ScheduleId;
  admission_revision: string;
  occurrence_utc: string;
}
/**
 * Exact target of a native delivery, independent of its definition owner.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduleBinding".
 */
export interface ScheduleBinding {
  session_id: SessionId;
  node_id: SessionNodeId;
  conversation_id: ConversationId;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduledWorkflowEffect".
 */
export interface ScheduledWorkflowEffect {
  ordinal: string;
  node: WorkflowNodeInstance;
  kind: ScheduledEffectKind;
  owner: ScheduledEffectOwner;
  physical_settlement_proven: boolean;
  diagnostic?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduleCatalogPage".
 */
export interface ScheduleCatalogPage {
  entries: ScheduleValue[];
  next?: ScheduleCatalogCursor | null;
}
/**
 * Public value. Execution settings, claims and pin internals stay in native storage.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduleValue".
 */
export interface ScheduleValue {
  id: ScheduleId;
  revision: string;
  title: string;
  kind: ScheduleKind;
  rrule: string;
  prompt?: string | null;
  prompt_ref?: ScheduleContentRef | null;
  workflow_id?: WorkflowId | null;
  workflow_arguments?: unknown;
  pinned_workflow_version?: string | null;
  target: ScheduleTarget;
  status: ScheduleStatus;
  scheduledAt?: string | null;
  scheduledAtLocal?: string | null;
  timezone: string;
  updatedAt: string;
  lastDelivery?: LastDelivery | null;
  lastError?: ScheduleFailure | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduleContentRef".
 */
export interface ScheduleContentRef {
  bytes: string;
  blake3: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "LastDelivery".
 */
export interface LastDelivery {
  occurrenceId: string;
  scheduledAt: string;
  deliveredAt: string;
  targetSessionId: SessionId;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ScheduleFailure".
 */
export interface ScheduleFailure {
  code: string;
  message: string;
}
/**
 * Bounded paths and counts from one completed observation.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ChangesSummary".
 */
export interface ChangesSummary {
  /**
   * Absolute index of the first file. Comparisons use offset + row.
   */
  offset: number;
  previous_offset?: number | null;
  next_offset?: number | null;
  files: ChangedFile[];
  total: number;
  added: number;
  deleted: number;
}
/**
 * One file's actual net change during an attempt.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ChangedFile".
 */
export interface ChangedFile {
  path: string;
  display: string;
  added: number;
  deleted: number;
  binary: boolean;
  oversized: boolean;
}
/**
 * Bounded comparison of the recorded endpoints of one file.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "FileComparison".
 */
export interface FileComparison {
  hunks: ComparisonHunk[];
  binary: boolean;
  oversized: boolean;
  truncated: boolean;
}
/**
 * Three lines of shared context around a group of edits.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ComparisonHunk".
 */
export interface ComparisonHunk {
  old_start: number;
  new_start: number;
  old_text: string;
  new_text: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliarySubmissionReceipt".
 */
export interface AuxiliarySubmissionReceipt {
  call_id: AuxiliaryCallId;
  correlation: CorrelationId;
  scope: AuxiliaryAttribution;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliaryStatus".
 */
export interface AuxiliaryStatus {
  call_id: AuxiliaryCallId;
  executing: boolean;
  inference_stopped: boolean;
  outcome?: AuxiliaryCallOutcome | null;
  settlement_confirmed: boolean;
  result: ResultAvailability;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliaryResult".
 */
export interface AuxiliaryResult {
  call_id: AuxiliaryCallId;
  final_request_id?: RequestId | null;
  execution?: AuxiliaryCallOutcome | null;
  value: ConsumerResult;
}
/**
 * Native source metadata. Only a sealed snapshot authorizes delivery bytes.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionFileReference".
 */
export interface SessionFileReference {
  scope: SessionFileScope;
  /**
   * Populated only after the complete source has been sealed.
   */
  snapshot?: DeliverySnapshot | null;
  /**
   * Normalized Client source, relative to the workspace when inside it.
   */
  path: string;
  /**
   * Original filename, including spaces and Unicode.
   */
  name: string;
  /**
   * Bounded optional user-facing description.
   */
  description?: string | null;
  /**
   * Inert viewer classification. It confers no filesystem authority.
   */
  mime_type: string;
}
/**
 * Immutable historical resolution scope.
 */
export interface SessionFileScope {
  /**
   * Original Conversation. Copies retain this identity verbatim.
   */
  conversation_id: string;
  /**
   * Device/inode identity of the authorized root, encoded losslessly.
   */
  device: string;
  /**
   * Root inode; never silently rebound after root replacement.
   */
  inode: string;
}
/**
 * A sealed file and its actual originating invocation, including nested calls.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "DeliverySnapshot".
 */
export interface DeliverySnapshot {
  artifact_id: ArtifactId;
  invocation: ToolInvocationId;
}
/**
 * Resolve path against the selected App Server's HTTP(S) origin. Only an
 * owned stdio child supplies a loopback port; never a server filesystem path.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ArchiveDownloadDescriptor".
 */
export interface ArchiveDownloadDescriptor {
  path: string;
  filename: string;
  expires_in_seconds: number;
  loopback_port?: number | null;
}
/**
 * Native bounds resolved within a read transaction.
 */
export interface ConversationReadCut1 {
  conversation_id: ConversationId;
  through: string;
  journal: string;
  transcript: string;
  /**
   * Advances on every edit/removal/adoption of a mutable pending transcript body.
   */
  mutation_revision: string;
  /**
   * Immutable canonical Ledger frontier at this same native transaction cut.
   */
  ledger_through: string;
  /**
   * Native model-context structure revision, separate from canonical history.
   */
  surface_revision: string;
  /**
   * Actual retained transcript count, distinct from its positional frontier.
   */
  transcript_total: string;
  /**
   * Native acceptance frontier, including pending Context without transcript positions.
   */
  pending_through: string;
  /**
   * Exact pending count at this cut, separate from transcript collection size.
   */
  pending_total: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ArtifactPage".
 */
export interface ArtifactPage {
  version: string;
  offset: string;
  bytes: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "UploadDescriptor".
 */
export interface UploadDescriptor {
  path: string;
  loopback_port?: number | null;
  expires_in_seconds: number;
}
/**
 * A successful ordered file allocation. Paths are a presentation of ownership,
 * never input authority or canonical message identity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "UploadedFile".
 */
export interface UploadedFile {
  receipt: UploadReceipt;
  file: UploadedFileRef;
  path: string;
}
/**
 * Runtime-authored identity of a Session-owned mutable workspace file.
 * The owning Session supplies allocation roots; history never stores host paths.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "UploadedFileRef".
 */
export interface UploadedFileRef {
  batch_id: string;
  name: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ServerDiagnostics".
 */
export interface ServerDiagnostics {
  lifecycle: ServerLifecycle;
  policy: AppServerPolicy;
  loaded: number;
  loading: number;
  unloading: number;
  active_roots: number;
  external_attachments: number;
  sessions: SessionResidencyDiagnostic[];
  admission_refusals: {
    [k: string]: string;
  };
  shutdown_failures: string;
  shutdown_timeouts: string;
  unload_failures: string;
  transport: TransportDiagnostics;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionResidencyDiagnostic".
 */
export interface SessionResidencyDiagnostic {
  session_id: SessionId;
  conversation_id: ConversationId;
  residency: ResidencyState;
  incarnation?: RuntimeIncarnationId | null;
  external_attachments: number;
  operations: number;
  active_root: boolean;
  idle_for_ms?: string | null;
  idle_remaining_seconds?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TransportDiagnostics".
 */
export interface TransportDiagnostics {
  websocket_connections: number;
  stdio_connections: number;
  connection_refusals: string;
  delivery_failures: string;
  max_message_bytes: number;
  outbound_queue_messages: number;
  outbound_queue_bytes: number;
  in_flight_requests: number;
  write_deadline_seconds: string;
}
/**
 * Public metadata for one committed compaction.
 *
 * Every field is derived from an actual local checkpoint commit. The
 * independent projection disclosure carries summary content; canonical
 * execution rows never acquire a fabricated summary identity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientCompactionView".
 */
export interface RuntimeClientCompactionView {
  /**
   * Stable native operation that installed this checkpoint.
   */
  operation_id: string;
  /**
   * The local committed projection generation.
   */
  generation: string;
  /**
   * The independently durable checkpoint identity.
   */
  checkpoint_id: string;
  /**
   * Checkpoint activation order, independent of the Ledger and Journal domains.
   */
  activation_id: string;
  tokens_before: TokenMeasurement;
  /**
   * The deterministic estimate of the rebuilt request context.
   */
  estimated_tokens_after: string;
}
/**
 * The pre-compaction input measurement and its provenance.
 */
export interface TokenMeasurement {
  /**
   * The measured or estimated input token count.
   */
  input_tokens: string;
  /**
   * How the measurement was obtained.
   */
  source: 'provider_reported' | 'provider_anchored' | 'estimated';
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ProjectionPage".
 */
export interface ProjectionPage {
  records: RuntimeClientProjectionHeadView[];
  next_activation?: ProjectionActivationId | null;
}
/**
 * Projection ownership is independent of the local execution trajectory.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientProjectionHeadView".
 */
export interface RuntimeClientProjectionHeadView {
  checkpoint_id: CheckpointId;
  activation_id: ProjectionActivationId;
  /**
   * Insert the historical marker after this native transcript position.
   * Captured at activation; independent of Ledger and Journal coordinates.
   */
  transcript_anchor: string;
  base_frontier: LedgerFrontier;
  activation_ledger: LedgerFrontier;
  origin: OriginActivation;
  destination_installation?: LineageInstallationId | null;
  original_items: number;
  derived_items: number;
  summary_preview?: TraceText | null;
}
/**
 * Immutable source activation. Destination installation is a different coordinate.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "OriginActivation".
 */
export interface OriginActivation {
  conversation_id: ConversationId;
  activation: ProjectionActivationId;
  completed_journal: JournalFrontier;
}
/**
 * Bounded text with an explicit completeness statement.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceText".
 */
export interface TraceText {
  text: string;
  truncated: boolean;
}
/**
 * One finite page of bounded summary records, oldest first.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TracePage".
 */
export interface TracePage {
  read_cut?: CheckpointReadCut | null;
  /**
   * Current-cut repairs for explicitly requested loaded identities.
   */
  updates?: TraceLifecycle[];
  records: TraceRecord[];
  /**
   * Cuts owned by records that belong to an ancestor segment. A record not
   * named here resolves through `read_cut`.
   */
  record_cuts?: {
    [k: string]: CheckpointReadCut;
  };
  next_cursor?: TraceCursor | null;
}
/**
 * Refresh of an already loaded record, resolved at the server's snapshot cut.
 *
 * Mutable lifecycle and resolved native location travel here. Immutable historical input is
 * never repeated, because it cannot have changed.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceLifecycle".
 */
export interface TraceLifecycle {
  fields: TraceFieldSource[];
  collections: CollectionFrontier[];
  id: string;
  location: TraceLocation;
  state: TraceState;
  timing: TraceTiming;
  request?: TraceRequestOutcome | null;
  tool?: TraceToolOutcomeUpdate | null;
  compaction?: TraceCompaction | null;
  message_id?: MessageId | null;
  attachments: TraceArtifact[];
  truncated: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ContentBinding".
 */
export interface ContentBinding {
  /**
   * Projection-owned structural selection inside `CanonicalJsonV1` bytes.
   */
  source_path?: string[] | null;
  path: string[];
  content_ref: ContentRef;
  deferred: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CollectionFrontier".
 */
export interface CollectionFrontier {
  domain: string;
  revision: string;
  total: string;
  loaded: string;
  next_offset?: string | null;
}
/**
 * Current native ownership, including an idle input's answering Attempt.
 */
export interface TraceLocation {
  attempt_id?: AttemptId | null;
  attempt_id_source?: AttemptIdentitySource | null;
  step_id?: TurnId | null;
  step_id_source?: TraceFieldSource | null;
}
/**
 * An exact immutable native Journal field authorized by the checkpoint read cut.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "JournalFieldRef".
 */
export interface JournalFieldRef {
  sequence: number;
  path: string[];
  encoded_bytes: number;
}
/**
 * Two authoritative instants, or fewer.
 *
 * `duration_ms` exists exactly when both endpoints do. Receipt time, render
 * time and reconnect time are never endpoints.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceTiming".
 */
export interface TraceTiming {
  started_at: string;
  ended_at?: string | null;
  duration_ms?: string | null;
}
/**
 * Mutable request outcome only.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceRequestOutcome".
 */
export interface TraceRequestOutcome {
  failure_kind?: ModelErrorKind | null;
  usage?: ModelUsage | null;
  generation?: TraceGeneration | null;
}
/**
 * Providers do not expose identical token metrics; this is the stable
 * common core. Provider SDK usage objects never appear here.
 * Missing provider metrics remain absent; a reported zero is `Some(0)`.
 * These are native u64 quantities, not byte offsets. Observation transports
 * use the existing exact decimal codec without narrowing provider evidence.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelUsage".
 */
export interface ModelUsage {
  /**
   * Input tokens consumed by the request.
   */
  input_tokens?: string | null;
  /**
   * Output tokens produced by the response.
   */
  output_tokens?: string | null;
  /**
   * Total tokens, where the provider reports or can derive them.
   */
  total_tokens?: string | null;
  /**
   * Optional normalized usage details.
   */
  details?: UsageDetails | null;
}
/**
 * Optional normalized token details where providers expose them.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "UsageDetails".
 */
export interface UsageDetails {
  /**
   * Tokens consumed by reasoning.
   */
  reasoning_tokens?: string | null;
  /**
   * Input tokens served from cache.
   */
  cached_input_tokens?: string | null;
  /**
   * Input tokens written to the provider cache.
   */
  cache_write_input_tokens?: string | null;
}
/**
 * Derived generation metrics for one actual request.
 *
 * Every field is `None` unless its authoritative endpoints exist. A missing
 * metric states that rustX did not observe what the metric measures.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceGeneration".
 */
export interface TraceGeneration {
  /**
   * Request-relative monotonic phase positions, only with a native clock bridge.
   */
  timeline?: TraceGenerationTimeline | null;
  /**
   * Milliseconds from the request's dispatch frontier to its first output.
   */
  ttft_ms?: string | null;
  /**
   * Milliseconds from the first output to the provider terminal.
   */
  generation_ms?: string | null;
  /**
   * Milliseconds from the dispatch frontier to the provider terminal.
   */
  terminal_ms: string;
  /**
   * Output tokens per second, present only when usage and both decode
   * endpoints exist and the decode span is measurable.
   */
  output_tokens_per_second?: number | null;
}
/**
 * All offsets share the paired durable request-start origin. The browser must
 * not stretch them to fit the independently recorded Journal wall duration.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceGenerationTimeline".
 */
export interface TraceGenerationTimeline {
  dispatch_ms: string;
  first_output_ms?: string | null;
  last_output_ms?: string | null;
  terminal_ms: string;
}
/**
 * Mutable Tool outcome only.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceToolOutcomeUpdate".
 */
export interface TraceToolOutcomeUpdate {
  started: boolean;
  outcome?: TraceToolOutcome | null;
  detail?: TracePreview | null;
}
/**
 * A one-line summary preview of longer content.
 *
 * Whitespace is collapsed so a multi-paragraph message occupies one ledger
 * row. This is presentation shaping of already-permitted content, not a
 * second copy of it: the complete value is reached through detail.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TracePreview".
 */
export interface TracePreview {
  text: string;
  truncated: boolean;
}
/**
 * Original admission and independently published lifecycle at this read cut.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceCompaction".
 */
export interface TraceCompaction {
  mode: CompactionMode;
  status?: CompactionOperationStatus | null;
  outcome?: TraceCompactionOutcome | null;
}
/**
 * One runtime-admitted operation. Attribution never grants Attempt ownership.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CompactionOperationStatus".
 */
export interface CompactionOperationStatus {
  operation_id: CompactionOperationId;
  admission_generation: string;
  triggering_attempt_id?: AttemptId | null;
  waiting_attempt_id?: AttemptId | null;
  phase: CompactionOperationPhase;
  accepted_fragments: number;
  diagnostic?: string | null;
}
/**
 * Safe reference to the existing native artifact carrier, never a path.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceArtifact".
 */
export interface TraceArtifact {
  artifact_id: ArtifactId;
  image: boolean;
  name?: string | null;
  mime_type?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceRecord".
 */
export interface TraceRecord {
  fields: TraceFieldSource[];
  collections: CollectionFrontier[];
  /**
   * Stable native Trace identity. Selection and detail reads use it, and
   * it survives paging, prepending and reconnect for the same record.
   */
  id: string;
  /**
   * Opaque Trace-only exclusive boundary, valid only in its conversation.
   *
   * It is not a live cursor, a transcript cursor, an Event Journal sequence,
   * a Request ID, or an artifact ID. Clients order by it and page with it;
   * they never parse it.
   */
  position: string;
  location: TraceLocation1;
  kind: TraceKind;
  state: TraceState;
  timing: TraceTiming;
  /**
   * One-line content preview, so a ledger row carries meaning rather than
   * an identity alone.
   */
  preview?: TracePreview | null;
  /**
   * Canonical Context delivered by this contribution emission.
   */
  context?: TraceContextPresentation | null;
  request?: TraceRequestSummary | null;
  tool?: TraceToolSummary | null;
  compaction?: TraceCompaction | null;
  /**
   * Canonical `ToolCall` proposals of an Assistant record, in block order.
   */
  calls: TraceToolCall[];
  /**
   * Exact native detached execution / Subagent / Workflow / interaction ID.
   */
  native_id?: string | null;
  agent_id?: AgentId | null;
  activation_id?: SubagentId | null;
  /**
   * Frozen admission source; client controls never invent a model Tool call.
   */
  workflow_deadline?: WorkflowDeadline | null;
  workflow_run_id?: WorkflowRunId | null;
  activation_origin?: AgentActivationOrigin | null;
  /**
   * The exact outer `ToolCall` this Tool-owned domain record belongs to,
   * copied from the native start fact. It is presentation and navigation
   * correlation only: it confers no lifecycle, ownership, settlement or
   * cancellation authority, and it is never resolved from a Tool name, a
   * timestamp, row adjacency or the loaded page.
   */
  originating_tool_call_id?: ToolCallId | null;
  /**
   * Canonical accepted message; publication without acceptance is absent.
   */
  message_id?: MessageId | null;
  attachments: TraceArtifact[];
  /**
   * The committed change of a `configuration` record, as recorded.
   */
  configuration?: ConfigurationChange | null;
  /**
   * The exact effective instructions that `configuration` record's commit
   * installed, read through `content_read` whether or not a request used
   * them.
   */
  configuration_instructions?: ContentRef | null;
  /**
   * The JSON catalog of the Tools and Skills that commit affected, before
   * and after.
   */
  configuration_catalog?: ContentRef | null;
  /**
   * Whether this record has heavy detail available for inspection.
   */
  has_detail: boolean;
  truncated: boolean;
}
/**
 * Server-resolved native grouping of one record.
 *
 * `TurnId` is the logical model step inside an Attempt. An actual request
 * retry never allocates a new step, so retries of one step group together.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceLocation".
 */
export interface TraceLocation1 {
  attempt_id?: AttemptId | null;
  attempt_id_source?: AttemptIdentitySource | null;
  step_id?: TurnId | null;
  step_id_source?: TraceFieldSource | null;
}
/**
 * One canonical request Context fact introduced by one actual request.
 *
 * Identity and order come from the immutable `RequestSnapshot`; content
 * comes from keyed Message Ledger reads. Neither the browser nor Trace
 * itself decides which request introduced a Context fact: the request that
 * committed the identity atomically with its own start did.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceContextPresentation".
 */
export interface TraceContextPresentation {
  /**
   * This Context also has an original emission record in the captured cut.
   */
  emitted?: boolean;
  message_id?: MessageId | null;
  locator: CanonicalContentLocator;
  fields: TraceFieldSource[];
  /**
   * Exact producer from the committed accepted-contribution record.
   */
  producer:
    | {
        Native: NativeContextContributor;
      }
    | {
        CertifiedExtension: CertifiedExtensionIdentity;
      };
  context_kind: TraceContextKind;
  /**
   * The exact native producer, copied from the canonical message's own
   * `UserSource`. It is never inferred from the context family, the
   * contributor list, the assembly generation, message order, text, or
   * the current extension registry.
   */
  source:
    | {
        type: 'runtime';
      }
    | {
        contributor: CertifiedExtensionIdentity;
        type: 'certified_extension';
      };
  preview?: TracePreview | null;
  attachments: TraceArtifact[];
  truncated: boolean;
}
/**
 * Bounded request facts carried by a pageable summary row.
 *
 * The historical request input — system prompt, reconstructed context, Tool
 * definitions — is deliberately absent. It lives in detail so a page of 32
 * requests does not carry 32 complete model contexts.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceRequestSummary".
 */
export interface TraceRequestSummary {
  accepted_message_locator?: CanonicalContentLocator | null;
  request_id?: RequestId | null;
  request_id_source?: TraceFieldSource | null;
  /**
   * Native actual-request ordinal within the logical step. Zero is the
   * initial request; retry and recovery requests continue the sequence.
   * It is read from the frozen snapshot, never inferred from timestamps.
   */
  retry_number: number;
  provider_id?: ProviderId | null;
  max_retries?: number | null;
  retry_delay_ms?: string | null;
  assistant_message_id?: MessageId | null;
  assistant_message_id_source?: TraceFieldSource | null;
  /**
   * Historical model, from the request's own immutable snapshot.
   */
  model?: string | null;
  model_source?: TraceFieldSource | null;
  /**
   * The exact preceding actual request's failure class, when recorded.
   */
  previous_failure_kind?: ModelErrorKind | null;
  failure_kind?: ModelErrorKind | null;
  usage?: ModelUsage | null;
  generation?: TraceGeneration | null;
  system_prompt: TraceSystemPromptPresentation;
  predecessor: TraceRequestPredecessor;
  input_relation: TraceRequestInputRelation;
  compaction_adoption?: TraceCompactionAdoption | null;
  tool_catalog: TraceToolCatalogState;
  /**
   * Canonical request Context this exact request introduced, in the order
   * frozen by `RequestSnapshot.request_context_ids`. A retry or recovery
   * request reuses admitted context and therefore introduces none.
   */
  context_additions: TraceContextPresentation[];
  /**
   * Whether the Context list was shortened by the Trace summary bound.
   */
  context_truncated: boolean;
  context_total: string;
  context_domain: string;
  context_next_offset?: number | null;
}
/**
 * Request-relative System Prompt presentation, resolved natively so the
 * browser never compares request details to discover a prompt change.
 */
export interface TraceSystemPromptPresentation {
  state: TraceSystemPromptState;
  /**
   * One-line preview of the prompt this request introduced. Absent for
   * `Unchanged`, where the preceding request's row already carries it.
   * A present but empty preview records an empty historical prompt.
   */
  preview?: TracePreview | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceCompactionAdoption".
 */
export interface TraceCompactionAdoption {
  checkpoint_id: CheckpointId;
  summary_ordinal: number;
}
/**
 * Bounded Tool facts carried by a pageable summary row.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceToolSummary".
 */
export interface TraceToolSummary {
  call_id?: ToolCallId | null;
  tool_id?: ToolId | null;
  occurrence?: RuntimeClientToolOccurrence | null;
  fields: TraceFieldSource[];
  /**
   * Recorded model-facing name, when the canonical proposal is loadable.
   */
  name?: string | null;
  /**
   * Bounded canonical arguments; absent only when the exact proposal is unavailable.
   */
  arguments?: TracePreview | null;
  /**
   * Whether execution started, as proven by its own durable start fact.
   */
  started: boolean;
  /**
   * Typed outcome class, present only once the execution settled.
   */
  outcome?: TraceToolOutcome | null;
  /**
   * Bounded typed error or status detail from the canonical result.
   */
  detail?: TracePreview | null;
}
/**
 * One canonical `ToolCall` the model proposed.
 *
 * A proposal proves that the generation assembled a call. It never proves
 * that execution started: a started Tool record is separate evidence.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceToolCall".
 */
export interface TraceToolCall {
  call_id?: ToolCallId | null;
  tool_id?: ToolId | null;
  name?: string | null;
  occurrence: RuntimeClientToolOccurrence;
  fields: TraceFieldSource[];
}
/**
 * Frozen wall-clock projection. Execution uses the native monotonic deadline.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowDeadline".
 */
export interface WorkflowDeadline {
  started_at_millis: number;
  effective_millis: number;
  source: WorkflowDeadlineSource;
  settled_at_millis?: number | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentDelivery".
 */
export interface AgentDelivery {
  mode: ReportMode;
  attempt: AttemptId;
  direct?: ToolCallOccurrenceRef | null;
}
/**
 * The typed semantic summary of one actual configuration commit.
 *
 * Recorded once per commit that changed something; never for preparation,
 * a file notification or a commit with no effective semantic change. It
 * names what changed, not the bodies: the exact prompt and Tool schemas a
 * request used remain in that request's own immutable snapshot.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ConfigurationChange".
 */
export interface ConfigurationChange {
  reason: ConfigurationChangeReason;
  /**
   * The Session binding revision this commit replaced.
   */
  previous_binding_revision: string;
  /**
   * The Session binding revision this commit installed.
   */
  binding_revision: string;
  /**
   * The changed domains, in their stable order.
   */
  domains: ConfigurationDomain[];
  tools: NamedChanges;
  skills: NamedChanges;
  /**
   * The byte length of the effective system instructions this commit
   * installed. The fact retains them exactly, readable in bounded ranges
   * even when no request ever used them.
   */
  instructions_bytes: string;
  /**
   * The byte length of the retained JSON catalog of every Tool and Skill
   * this commit added, changed or removed, with their before and after
   * states.
   */
  catalog_bytes: string;
}
/**
 * Named-item differences of one catalog. A same-name item whose definition
 * changed is `changed`, never a removal plus an addition.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "NamedChanges".
 */
export interface NamedChanges {
  added: BoundedNames;
  removed: BoundedNames;
  changed: BoundedNames;
}
/**
 * A bounded, ordered list of names with its exact total.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BoundedNames".
 */
export interface BoundedNames {
  /**
   * Sorted names: at most [`CONFIGURATION_CHANGE_NAME_LIMIT`] of them,
   * within [`CONFIGURATION_CHANGE_NAME_BYTES`] encoded bytes.
   */
  names: string[];
  /**
   * The exact number of names in this category.
   */
  total: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceLiveInspection".
 */
export interface TraceLiveInspection {
  revision: string;
  first_output_ms?: string | null;
  tool_result?: unknown;
}
/**
 * A contiguous native history window ending at the selected execution.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceToolLocation".
 */
export interface TraceToolLocation {
  record_id: string;
  page: TracePage;
}
/**
 * A native history window containing one exact Workflow run's admitted start.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceWorkflowLocation".
 */
export interface TraceWorkflowLocation {
  record_id: string;
  page: TracePage;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ConversationWindow".
 */
export interface ConversationWindow {
  cut: ConversationReadCut;
  page: RuntimeClientTranscriptPage;
  newer_cursor?: RuntimeClientTranscriptCursor | null;
  target?: ObservedTurnIdentity | null;
  target_cursor?: RuntimeClientTranscriptCursor | null;
}
/**
 * One bounded newest-or-older page of derived transcript history.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientTranscriptPage".
 */
export interface RuntimeClientTranscriptPage {
  /**
   * Logical model steps and retained drafts at the page Journal cut.
   */
  model_recovery?: ModelRecoveryView | null;
  /**
   * The exact native source cut from which bodies and evidence were read.
   */
  source_cut?: ObservationReadCut | null;
  /**
   * Deferred bytes remain explicitly recoverable on older historical pages.
   */
  content?: ContentBinding[];
  collections?: CollectionFrontier[];
  /**
   * Native items whose structural display requires bounded further reading.
   */
  deferred_entries?: CheckpointPageItem[];
  /**
   * Last native transcript position inherited by this lineage; zero for an empty prefix.
   */
  inherited_through?: RuntimeClientTranscriptCursor | null;
  /**
   * Native whole-conversation totals, independent of this page.
   */
  statistics?: ConversationStatistics | null;
  /**
   * Items in chronological order within this page.
   */
  entries?: RuntimeClientTranscriptEntry[];
  /**
   * The exclusive cursor for the next older page.
   */
  next_cursor?: RuntimeClientTranscriptCursor | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelRecoveryView".
 */
export interface ModelRecoveryView {
  drafts: AbortedAssistantDraft[];
  chains: ModelRetryChain[];
}
/**
 * The cursor identifies either the inline Assistant row or its deferred descriptor.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AbortedAssistantDraft".
 */
export interface AbortedAssistantDraft {
  cursor: RuntimeClientTranscriptCursor;
  step: ModelStepKey;
  request_id: RequestId;
  /**
   * Pending until a retry schedule or Attempt terminal commits.
   */
  provenance?: AbortedDraftProvenance | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelStepKey".
 */
export interface ModelStepKey {
  conversation_id: ConversationId;
  attempt_id: AttemptId;
  step_id: TurnId;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelRetryChain".
 */
export interface ModelRetryChain {
  step: ModelStepKey;
  entries: ModelRetryEntry[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelRetryEntry".
 */
export interface ModelRetryEntry {
  failed_request_id: RequestId;
  failure_kind: ModelErrorKind;
  failure_message: string;
  scheduled_at: string;
  /**
   * The Journal position at which this schedule became durable.
   */
  scheduled_sequence: string;
  retry_delay_ms?: string | null;
  retry_index: number;
  retry_max: number;
  recovery: ModelRetryRecovery;
  state: ModelRetryState;
  /**
   * Preserved after closure. Absent when the retry never started.
   */
  started_request_id?: RequestId | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CheckpointPageItem".
 */
export interface CheckpointPageItem {
  /**
   * Whether a finite actionable summary includes its complete request body.
   */
  body_complete?: boolean | null;
  key?: CheckpointKey | null;
  offset: string;
  identity: string;
  value?: unknown;
  content: ContentBinding[];
  deferred: boolean;
}
/**
 * Original JSON key evidence for a field selected by a bounded ordinal locator.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CheckpointKey".
 */
export interface CheckpointKey {
  path: string[];
  preview: string;
  encoded_bytes: number;
}
/**
 * Whole-conversation execution totals, independent of any transcript window.
 * A lineage child includes its inherited turns' recorded execution, as a
 * `DeepSeek` Harness fork folds its copied prefix; it owns none of it.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ConversationStatistics".
 */
export interface ConversationStatistics {
  /**
   * Harness-style Turn and Step counts: native Attempt starts and Loop turns.
   */
  turns: string;
  steps: string;
  /**
   * Latest native Turn clock; never a browser receipt timestamp.
   */
  latest_turn?: ConversationTurnClock | null;
  /**
   * Summed measured work time, separate from usage coverage.
   */
  timing?: ConversationTiming | null;
  completed_responses: string;
  model_requests: string;
  /**
   * Known reported usage. Coverage is explicit; missing reports are not zero.
   */
  requests_with_usage: string;
  reported_usage?: ModelUsage | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ConversationTurnClock".
 */
export interface ConversationTurnClock {
  attempt_id?: AttemptId | null;
  attempt_id_deferred: boolean;
  attempt_id_source?: JournalFieldRef | null;
  started_at: string;
  ended_at?: string | null;
}
/**
 * Whole-conversation work time. Unlike a completed response's exact
 * aggregate, each figure sums only the requests or Tool executions that
 * measured it, and is absent until the first one did.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ConversationTiming".
 */
export interface ConversationTiming {
  /**
   * Summed dispatch-to-provider-terminal time of measured requests.
   */
  model_ms?: number | null;
  /**
   * Summed start-to-terminal time of settled foreground Tool executions.
   */
  tool_ms?: number | null;
  /**
   * Mean dispatch-to-first-output time over requests that produced output.
   */
  mean_ttft_ms?: number | null;
  /**
   * Output tokens over decode time, summed over requests that report
   * usage and a positive decode span.
   */
  output_tokens_per_second?: number | null;
}
/**
 * One derived transcript item and its stable durable cursor.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientTranscriptEntry".
 */
export interface RuntimeClientTranscriptEntry {
  input_id?: string | null;
  inbound?: RuntimeClientInboundReceipt | null;
  /**
   * Exact native Attempt process membership, derived by native owners.
   * Absence is not permission for a client to infer a process boundary.
   */
  turn_process?: TurnProcessView | null;
  /**
   * The native Attempt has not yet settled this accepted Assistant candidate.
   * A client retaining this row outside a refresh must reread it, not freeze absence.
   */
  response_pending?: boolean;
  /**
   * Exact completed-response evidence, never inferred by clients.
   */
  completed_response?: CompletedResponseView | null;
  /**
   * Canonical calls in block order with their native committed results.
   * A missing result means no committed result, never success or cancellation.
   */
  tool_calls?: ForegroundToolExecution[];
  /**
   * The cursor domain of durable transcript paging.
   */
  cursor: string;
  /**
   * The typed item resolved from a canonical durable owner.
   */
  item:
    | {
        turn: TurnProcessView;
        type: 'attempt_terminal';
      }
    | {
        /**
         * The canonical or durably accepted message.
         */
        message:
          | (UserMessageBlock & {
              role: 'user';
            })
          | (AssistantMessageBlock & {
              role: 'assistant';
            })
          | (ToolMessageBlock & {
              role: 'tool';
            });
        type: 'message';
      }
    | {
        /**
         * Identifies one durable runtime event.
         */
        event_id: string;
        /**
         * Event timestamp.
         */
        timestamp: string;
        /**
         * Owning Attempt; absent for native Scheduled work.
         */
        attempt_id?: AttemptId | null;
        /**
         * Owning turn; absent for native Scheduled work.
         */
        turn_id?: TurnId | null;
        /**
         * Interaction identity.
         */
        interaction_id: string;
        /**
         * Bounded durable subject.
         */
        subject:
          | {
              review: ReviewSpecification;
              type: 'review';
            }
          | {
              /**
               * Caller correlation for one native invocation. Capability source is
               * independently represented by [`ToolOrigin`].
               */
              invocation_id:
                | {
                    call_id: ToolCallId;
                    caller: 'agent';
                  }
                | {
                    node: WorkflowNodeInstance;
                    /**
                     * Which call of the visit: 0, then one more per retry, so each call
                     * is its own invocation with its own approval and events.
                     */
                    retry?: number;
                    caller: 'workflow';
                  }
                | {
                    attempt_id: AttemptId;
                    parent: ToolCallOccurrenceRef;
                    child_sequence: number;
                    caller: 'programmatic';
                  };
              /**
               * Identifies a tool definition in the capability set.
               */
              tool_id: string;
              /**
               * The model-facing tool name.
               */
              tool_name: string;
              /**
               * The digest of the canonical model-issued arguments.
               */
              arguments_digest: string;
              /**
               * The bounded policy explanation shown to the client.
               */
              reason: string;
              type: 'approval';
            }
          | {
              invocation_id: ToolInvocationId;
              requester: InteractionRequester;
              questionnaire: QuestionnaireSpecification1;
              type: 'questionnaire';
            };
        type: 'interaction_requested';
      }
    | {
        /**
         * Identifies one durable runtime event.
         */
        event_id: string;
        /**
         * Event timestamp.
         */
        timestamp: string;
        /**
         * Owning Attempt; absent for native Scheduled work.
         */
        attempt_id?: AttemptId | null;
        /**
         * Owning turn; absent for native Scheduled work.
         */
        turn_id?: TurnId | null;
        /**
         * Interaction identity.
         */
        interaction_id: string;
        /**
         * Bounded durable settlement.
         */
        settlement:
          | {
              response: ReviewResponse;
              type: 'reviewed';
            }
          | {
              kind: ToolDeadlineKind;
              type: 'deadline_expired';
            }
          | {
              type: 'approved';
            }
          | {
              /**
               * The bounded client-facing denial reason.
               */
              reason: string;
              type: 'denied';
            }
          | {
              submission: QuestionnaireSubmission1;
              type: 'questionnaire_submitted';
            }
          | {
              type: 'questionnaire_declined';
            }
          | {
              /**
               * Why an operation was cancelled.
               */
              reason:
                | 'user_requested'
                | 'runtime_shutdown'
                | 'parent_cancelled'
                | 'subagent_execution_deadline_exceeded';
              type: 'cancelled';
            };
        type: 'interaction_settled';
      }
    | {
        sequence: number;
        invocation: ToolInvocationId;
        after_nodes: number;
        head: RuntimeClientDeliveryHead;
        type: 'workflow_delivery';
      }
    | {
        /**
         * Identifies one durable runtime event.
         */
        event_id: string;
        /**
         * Event timestamp.
         */
        timestamp: string;
        change: ConfigurationChange1;
        type: 'configuration_applied';
      };
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientInboundReceipt".
 */
export interface RuntimeClientInboundReceipt {
  trigger: ProducerTrigger;
  followup: boolean;
}
/**
 * One native process owner shared by live, successful and unsuccessful Turns.
 * Repeated on each exact member so bounded pages are independently resolvable.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TurnProcessView".
 */
export interface TurnProcessView {
  conversation_id: ConversationId;
  attempt_id?: AttemptId | null;
  attempt_id_source?: AttemptIdentitySource | null;
  /**
   * Original terminal Journal identity, absent while running or inherited.
   */
  event_id?: EventId | null;
  /**
   * The cursor domain of durable transcript paging.
   */
  control_cursor: string;
  final_message_id?: MessageId | null;
  /**
   * Exact final canonical identity, present only for a proven completed response.
   */
  final_message_locator?: CanonicalContentLocator | null;
  final_message_id_deferred: boolean;
  /**
   * Original canonical metadata retains identities omitted from the inline view.
   */
  final_message_id_source?: ContentRef | null;
  message_count: number;
  tool_call_count: number;
  outcome: TurnProcessOutcome;
  cancellation_reason?: CancellationReason | null;
  /**
   * Normalized terminal failure, retained at its durable transcript position.
   */
  failure?: RuntimeClientAttemptFailure | null;
  started_at?: string | null;
  ended_at?: string | null;
}
/**
 * Derived response view over local execution or inherited lineage provenance.
 * Canonical content remains in the Message Ledger.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CompletedResponseView".
 */
export interface CompletedResponseView {
  closing_message_id?: MessageId | null;
  closing_locator: CanonicalContentLocator;
  retry_locator?: CanonicalContentLocator | null;
  deferred_fields: string[][];
  origin: ObservedResponseOrigin;
  /**
   * Durable completion timestamp; never a browser receipt time.
   */
  completed_at: string;
  /**
   * The identity of one exact historical Conversation Surface state.
   *
   * A revision is a monotonic counter in its own identity domain. The empty
   * Surface of a new conversation is [`SurfaceRevision::INITIAL`] (`0`), and
   * every accepted [`SurfaceOp`] advances it by exactly one, so revision `n`
   * is precisely "the Surface after the first `n` accepted operations".
   *
   * A revision is deliberately **not** a `MessageId`, an `AttemptId`, a
   * `RuntimeClientCursor`, an `InboundSequence`, an Event Journal sequence,
   * or a `CapabilityRevision`: none of those identify a Surface state, and
   * none of them may be substituted for one.
   */
  surface_revision: string;
  /**
   * Exact adopted ordinary input, when this Attempt has a replayable input.
   */
  retry_message_id?: MessageId | null;
  /**
   * All actual requests in the Attempt, only when every usage is known.
   */
  usage?: ModelUsage | null;
  timing?: CompletedResponseTiming | null;
  /**
   * Distinct provider-facing models of the Attempt's actual requests.
   */
  models?: string[];
}
/**
 * Original execution owner, including for inherited historical responses.
 */
export interface ObservedResponseOrigin {
  conversation_id: ConversationId;
  attempt_id?: AttemptId | null;
  attempt_id_source?: AttemptIdentitySource | null;
  closing_message_id?: MessageId | null;
}
/**
 * Historical product timing derived from native lifecycle and generation evidence.
 * Missing evidence stays absent; these are not destination execution facts.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CompletedResponseTiming".
 */
export interface CompletedResponseTiming {
  /**
   * Authoritative successful Attempt completion minus its start timestamp.
   */
  total_duration_ms?: number | null;
  /**
   * First actual request's adapter-dispatch-to-first-output duration.
   */
  ttft_ms?: number | null;
  /**
   * Sum of output-producing requests' first-output-to-provider-terminal spans.
   */
  generation_ms?: number | null;
  /**
   * Fully covered output usage divided by fully covered positive generation work.
   */
  output_tokens_per_second?: number | null;
}
/**
 * The foreground tool execution read model of one logical tool call.
 *
 * Keyed by the canonical logical tool-call identity, so parallel physical
 * completion timing can never corrupt logical identities or canonical
 * ordering. Native, MCP, and Python foreground executions converge through
 * this one shape.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ForegroundToolExecution".
 */
export interface ForegroundToolExecution {
  code_mode?: CodeModeObservation | null;
  occurrence: RuntimeClientToolOccurrence;
  /**
   * Exact inline Assistant identity when bounded; `occurrence` remains authoritative.
   */
  message_id?: MessageId | null;
  /**
   * A stable index identifying one content block within the ordered content
   * list of the canonical message being assembled.
   *
   * Streaming facts (text deltas, reasoning deltas, provider continuation
   * state, tool-call content) reference the block they belong to by this
   * index, so interleaved and multiple blocks remain unambiguous without
   * exposing any provider-specific block id type.
   */
  block_index: number;
  /**
   * The logical tool-call identity.
   */
  call_id?: ToolCallId | null;
  metadata_ref?: ContentRef | null;
  assembly_complete: boolean;
  result_source?: JournalFieldRef | null;
  /**
   * Canonical-only settlement metadata, including before-Start outcomes.
   */
  result_metadata_ref?: ContentRef | null;
  /**
   * A committed canonical result is independent of execution-terminal Journal publication.
   */
  committed_result?: ToolExecutionResult | null;
  /**
   * The committed C result body is available through its exact metadata/payload sources.
   */
  committed_result_deferred: boolean;
  /**
   * The canonical tool identity.
   */
  tool_id?: ToolId | null;
  /**
   * The model-facing tool name at call time.
   */
  name: string;
  /**
   * The externally meaningful execution state.
   */
  state:
    | {
        /**
         * The assembled JSON arguments.
         */
        arguments: string;
        type: 'assembled';
      }
    | {
        /**
         * The assembled JSON arguments.
         */
        arguments: string;
        /**
         * The latest bounded progress, when any.
         */
        progress?: ToolProgress | null;
        type: 'running';
      }
    | {
        /**
         * The assembled JSON arguments.
         */
        arguments: string;
        result: ToolExecutionResult1;
        type: 'settled';
      };
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CodeModeObservation".
 */
export interface CodeModeObservation {
  total: number;
  children: CodeModeChild[];
  control_failure?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CodeModeChild".
 */
export interface CodeModeChild {
  sequence: number;
  name: string;
  tool_id: ToolId;
  /**
   * No input was prepared if cancellation won before preparation.
   */
  arguments?: string | null;
  result?: ToolExecutionResult | null;
  display?: ProgrammaticToolDisplay | null;
  state: CodeModeChildState;
  duration_ms?: number | null;
}
/**
 * The normalized outcome of one tool execution.
 *
 * `ToolMessageBlock` composes this type instead of duplicating its fields,
 * keeping one source of truth for tool results.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolExecutionResult".
 */
export interface ToolExecutionResult {
  /**
   * Accepted Todo replacements in native child admission order. Persisted
   * as message metadata, outside tool-owned model content.
   */
  todo_effects?: TodoEffect[];
  /**
   * Immutable native Workflow identity on the existing outer result.
   * Historical identity only: no execution state or continuation authority.
   * Its retention is exactly that of this result, never a separate registry.
   */
  workflow?: WorkflowToolReceipt | null;
  /**
   * Typed execution status, including unknown external outcomes.
   */
  status:
    | {
        type: 'success';
      }
    | {
        /**
         * Human-readable error message.
         */
        error: string;
        type: 'failed';
      }
    | {
        /**
         * The policy or human-readable approval reason.
         */
        reason: string;
        type: 'denied';
      }
    | {
        /**
         * Why an operation was cancelled.
         */
        reason:
          | 'user_requested'
          | 'runtime_shutdown'
          | 'parent_cancelled'
          | 'subagent_execution_deadline_exceeded';
        /**
         * Whether cancellation won before executor start or while execution
         * was already in flight.
         */
        phase: 'before_start' | 'during_execution';
        type: 'cancelled';
      }
    | {
        type: 'timed_out';
      }
    | {
        /**
         * A producer-owned diagnostic describing why certainty is
         * unavailable. It is rendered into the bounded model-facing
         * projection and is never parsed to decide semantics; the typed
         * variant itself is the certainty claim.
         */
        detail: string;
        type: 'outcome_unknown';
      };
  /**
   * Tool-owned result content.
   *
   * This content is TOOL-OWNED: [`ToolResultContent::Json`] is arbitrary
   * tool-owned structured data, and the runtime never infers semantics
   * from its property names. rustX reserves no ordinary JSON field names;
   * runtime-owned facts live in the typed fields of this struct. A
   * provider-independent, bounded model-facing representation is produced
   * by [`Self::model_facing_projection`]; producers do not append runtime
   * status or managed-output continuation text here.
   */
  content?: ToolResultContent[];
  /**
   * Execution duration in integer milliseconds (stable for persistence).
   */
  duration_ms: string;
  /**
   * Process exit code where the tool executed a process.
   */
  exit_code?: number | null;
  /**
   * Immutable managed Artifact references produced by the execution.
   */
  artifacts?: FileReference[];
  /**
   * Sealed Present deliveries, including successful child invocations retained
   * by their canonical outer result even when that outer call fails.
   */
  deliveries?: SessionFileReference[];
  /**
   * Truncation metadata where output was truncated.
   */
  truncation?: TruncationState | null;
  /**
   * Runtime-owned managed textual-output continuation metadata: where
   * the complete — or honestly partial — textual output of this result
   * lives in the conversation's managed tool-output store (Issue #86).
   * Absent for results whose output fits the model-facing content.
   *
   * This is the one typed source of truth for complete-vs-partial
   * managed output; producers never encode these facts as magic
   * properties of tool-owned JSON, and generic runtime publication code
   * consumes only this typed field, never arbitrary JSON keys.
   */
  managed_output?: ManagedOutputContinuation | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TodoEffect".
 */
export interface TodoEffect {
  child?: TodoChild | null;
  snapshot: TodoSnapshot;
}
/**
 * The enclosing Tool message supplies the parent occurrence, including after
 * lineage remaps the Assistant id. Direct replacements have no child identity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TodoChild".
 */
export interface TodoChild {
  attempt_id: AttemptId;
  child_sequence: number;
}
/**
 * The business result and the snapshot persisted for each accepted replacement.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TodoSnapshot".
 */
export interface TodoSnapshot {
  todos: TodoTask[];
  counts: TodoCounts;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TodoTask".
 */
export interface TodoTask {
  /**
   * Nonempty and unique in the list after trimming.
   */
  content: string;
  status: TodoStatus;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TodoCounts".
 */
export interface TodoCounts {
  pending: number;
  inProgress: number;
  completed: number;
}
/**
 * Identity of the executed program and the run admitted for this invocation.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowToolReceipt".
 */
export interface WorkflowToolReceipt {
  workflow_id: WorkflowId;
  program_digest: string;
  /**
   * Absent when the operation failed before admission.
   */
  run_id?: WorkflowRunId | null;
}
/**
 * A reference to a Tool-generated managed file artifact; never a user upload.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "FileReference".
 */
export interface FileReference {
  /**
   * Identifies a durable artifact produced or referenced by the runtime.
   *
   * An artifact is identified by an opaque runtime-owned id, never by a
   * local filesystem path: paths are executor concerns and are not a
   * universal durable artifact identity.
   */
  artifact_id: string;
  /**
   * Optional display name.
   */
  name?: string | null;
  /**
   * Optional MIME type.
   */
  mime_type?: string | null;
  /**
   * Optional human-readable description.
   */
  description?: string | null;
}
/**
 * Truncation metadata for tool output.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TruncationState".
 */
export interface TruncationState {
  /**
   * Whether the result content was truncated.
   */
  truncated: boolean;
  /**
   * Size of the untruncated output in bytes, when known.
   */
  original_bytes?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ProgrammaticToolDisplay".
 */
export interface ProgrammaticToolDisplay {
  source: string;
  tool_icons?: McpIcon[];
  source_icons?: McpIcon[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "McpIcon".
 */
export interface McpIcon {
  src: string;
  mimeType?: string | null;
  sizes?: string[] | null;
  theme?: McpIconTheme | null;
}
/**
 * A bounded structured progress notification of one tool execution.
 *
 * Progress is an execution fact, never canonical message history. All
 * fields are optional; an empty `ToolProgress` is a bare tick. The progress
 * message text is bounded by [`MAX_PROGRESS_MESSAGE_BYTES`].
 *
 * [`MAX_PROGRESS_MESSAGE_BYTES`]: crate::tools::limits::MAX_PROGRESS_MESSAGE_BYTES
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolProgress".
 */
export interface ToolProgress {
  /**
   * A short human-readable progress message, when there is one.
   */
  message?: string | null;
  /**
   * Completed units, when a total is known.
   */
  completed?: number | null;
  /**
   * Total units, when known.
   */
  total?: number | null;
}
/**
 * The normalized outcome of one tool execution.
 *
 * `ToolMessageBlock` composes this type instead of duplicating its fields,
 * keeping one source of truth for tool results.
 */
export interface ToolExecutionResult1 {
  /**
   * Accepted Todo replacements in native child admission order. Persisted
   * as message metadata, outside tool-owned model content.
   */
  todo_effects?: TodoEffect[];
  /**
   * Immutable native Workflow identity on the existing outer result.
   * Historical identity only: no execution state or continuation authority.
   * Its retention is exactly that of this result, never a separate registry.
   */
  workflow?: WorkflowToolReceipt | null;
  /**
   * Typed execution status, including unknown external outcomes.
   */
  status:
    | {
        type: 'success';
      }
    | {
        /**
         * Human-readable error message.
         */
        error: string;
        type: 'failed';
      }
    | {
        /**
         * The policy or human-readable approval reason.
         */
        reason: string;
        type: 'denied';
      }
    | {
        /**
         * Why an operation was cancelled.
         */
        reason:
          | 'user_requested'
          | 'runtime_shutdown'
          | 'parent_cancelled'
          | 'subagent_execution_deadline_exceeded';
        /**
         * Whether cancellation won before executor start or while execution
         * was already in flight.
         */
        phase: 'before_start' | 'during_execution';
        type: 'cancelled';
      }
    | {
        type: 'timed_out';
      }
    | {
        /**
         * A producer-owned diagnostic describing why certainty is
         * unavailable. It is rendered into the bounded model-facing
         * projection and is never parsed to decide semantics; the typed
         * variant itself is the certainty claim.
         */
        detail: string;
        type: 'outcome_unknown';
      };
  /**
   * Tool-owned result content.
   *
   * This content is TOOL-OWNED: [`ToolResultContent::Json`] is arbitrary
   * tool-owned structured data, and the runtime never infers semantics
   * from its property names. rustX reserves no ordinary JSON field names;
   * runtime-owned facts live in the typed fields of this struct. A
   * provider-independent, bounded model-facing representation is produced
   * by [`Self::model_facing_projection`]; producers do not append runtime
   * status or managed-output continuation text here.
   */
  content?: ToolResultContent[];
  /**
   * Execution duration in integer milliseconds (stable for persistence).
   */
  duration_ms: string;
  /**
   * Process exit code where the tool executed a process.
   */
  exit_code?: number | null;
  /**
   * Immutable managed Artifact references produced by the execution.
   */
  artifacts?: FileReference[];
  /**
   * Sealed Present deliveries, including successful child invocations retained
   * by their canonical outer result even when that outer call fails.
   */
  deliveries?: SessionFileReference[];
  /**
   * Truncation metadata where output was truncated.
   */
  truncation?: TruncationState | null;
  /**
   * Runtime-owned managed textual-output continuation metadata: where
   * the complete — or honestly partial — textual output of this result
   * lives in the conversation's managed tool-output store (Issue #86).
   * Absent for results whose output fits the model-facing content.
   *
   * This is the one typed source of truth for complete-vs-partial
   * managed output; producers never encode these facts as magic
   * properties of tool-owned JSON, and generic runtime publication code
   * consumes only this typed field, never arbitrary JSON keys.
   */
  managed_output?: ManagedOutputContinuation | null;
}
/**
 * Inbound information supplied to the current agent.
 *
 * A `UserMessageBlock` does not necessarily mean a human spoke: it is the
 * canonical home for anything inbound, including messages from other agents
 * (with [`UserSource::Agent`] provenance). Compaction summaries instead belong
 * to immutable model-context checkpoints. An inbound block
 * must never become `AssistantMessageBlock` or `ToolMessageBlock`, which are
 * reserved for output and actions of the current agent.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "UserMessageBlock".
 */
export interface UserMessageBlock {
  /**
   * Identifies a committed canonical message block.
   */
  id: string;
  /**
   * The inbound content.
   */
  content: UserContentBlock[];
  /**
   * Provenance: who supplied the inbound information.
   */
  source:
    | 'human'
    | {
        agent: {
          /**
           * Identifies an Agent independently of its finite activations.
           * For a continuable child, this is the durable Agent-domain identity of
           * its child Conversation and remains unchanged across resume.
           */
          agent_id: string;
        };
      }
    | {
        session: {
          session_id: string;
          name: string;
        };
      }
    | 'fleet'
    | 'external_system'
    | 'runtime'
    | {
        extension: {
          /**
           * The stable logical key of one certified extension.
           *
           * Package/content attestation is intentionally not part of this type.  A
           * package may be upgraded while preserving its logical ordering identity;
           * the assembly generation records the attestation separately.
           */
          contributor: string;
        };
      };
  /**
   * Typed kind of inbound information.
   */
  kind?:
    | 'actionable'
    | 'inject'
    | 'required_result'
    | 'queued_message'
    | {
        goal_continuation: GoalRef;
      }
    | 'message'
    | {
        context: ContextKind;
      };
  /**
   * The persisted UTC instant associated with the inbound message, when
   * the producer supplied one.
   *
   * An ordinary asynchronously delivered inbound message
   * ([`InboundKind::Message`]) carries the persisted instant of its
   * delivery; the producer supplies the original timestamp explicitly and
   * no wall-clock time is fabricated. Messages without a producer timestamp
   * remain representable: the field
   * defaults to `None` on deserialization and is omitted from the
   * canonical encoding while absent.
   */
  timestamp?: string | null;
}
/**
 * Authoritative bounded durable record.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "GoalSnapshot".
 */
export interface GoalSnapshot {
  reference: GoalRef;
  objective: string;
  phase: GoalPhase;
  activation: GoalActivation;
  blocked_reason?: string | null;
  autonomous_round_budget: number;
  autonomous_rounds_consumed: number;
  origin: GoalOrigin;
  last_round_message_id?: MessageId | null;
}
/**
 * The structured durable identity of one canonical Agent Status generation.
 *
 * The descriptor is attached to [`ContextKind::AgentStatus`] itself. Its
 * timestamp is the single Agent Status clock sample used to produce the
 * generation, and its typed module list is the source of truth for active
 * Surface visibility. Renderer text is never consulted for either fact.
 *
 * The fields are private so every value, including one decoded from durable
 * JSON, has non-empty, duplicate-free membership in deterministic semantic
 * order.
 *
 * ```compile_fail
 * use rustx_types::message::types::AgentStatusGenerationMetadata;
 *
 * fn mutate(metadata: &mut AgentStatusGenerationMetadata) {
 *     metadata.modules = Vec::new();
 * }
 * ```
 *
 * ```rust
 * use chrono::Utc;
 * use rustx_types::message::types::{AgentStatusGenerationMetadata, AgentStatusModuleId};
 *
 * let metadata = AgentStatusGenerationMetadata::new(
 *     Utc::now(),
 *     [AgentStatusModuleId::Time, AgentStatusModuleId::Todo],
 * )
 * .expect("canonical status metadata");
 * assert_eq!(
 *     metadata.modules(),
 *     &[AgentStatusModuleId::Time, AgentStatusModuleId::Todo]
 * );
 * assert!(metadata.contains(AgentStatusModuleId::Time));
 * ```
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentStatusGenerationMetadata".
 */
export interface AgentStatusGenerationMetadata {
  generated_at: string;
  modules: AgentStatusModuleId[];
  compaction_generation: string;
  timezone?: string | null;
  time_reasons: TimeReminderReason[];
  todo_reason?: TodoReminderReason | null;
  /**
   * @minItems 32
   * @maxItems 32
   */
  todo_progress_key?:
    | [
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number,
        number
      ]
    | null;
  work?: WorkEvidence | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkEvidence".
 */
export interface WorkEvidence {
  jobs: JobReminder[];
  delegates: DelegatedWork[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "JobReminder".
 */
export interface JobReminder {
  observed_at: string;
  job_id: JobId;
  activity: JobActivity;
  reasons: JobReminderReason[];
  repeat: number;
}
/**
 * Execution-owner evidence. Missing observations never imply inactivity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "JobActivity".
 */
export interface JobActivity {
  started_at?: string | null;
  last_output_at?: string | null;
  last_progress_at?: string | null;
  continuous_output: boolean;
  waiting: boolean;
  service: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "DelegatedWork".
 */
export interface DelegatedWork {
  subagent_id: SubagentId;
  agent_id: AgentId;
  task_name?: string | null;
  agent: string;
  waiting_for?: DelegatedWait | null;
}
/**
 * One completed model generation produced by the current agent.
 *
 * One generation becomes one immutable `AssistantMessageBlock` containing
 * multiple content blocks. Streaming deltas are never committed here; they
 * belong to `ModelEvent` until the generation completes. `send_message`
 * results and other inbound material from other agents never appear in this
 * role.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AssistantMessageBlock".
 */
export interface AssistantMessageBlock {
  /**
   * Identifies a committed canonical message block.
   */
  id: string;
  /**
   * Whether this entry contains an interrupted generation’s committed prefix.
   */
  aborted?: boolean;
  /**
   * The retained generation content.
   */
  content: AssistantContentBlock[];
}
/**
 * Model reasoning content.
 *
 * Readable reasoning stays separate from provider-specific opaque state.
 * Adapters may render the readable text as ordinary assistant history when
 * the target protocol has no native replay representation. Opaque state is
 * never flattened: it survives on the [`ProviderContinuationState`] boundary
 * for native continuation.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ReasoningBlock".
 */
export interface ReasoningBlock {
  /**
   * Producing invocation, when this reasoning has an attributed model owner.
   * Unattributed reasoning is readable history, never native replay authority.
   */
  origin?: ReplayOrigin | null;
  /**
   * The reasoning text, when the provider exposed it.
   */
  text?: string | null;
  /**
   * Provider continuation state required to continue the generation.
   */
  provider_state?: ProviderContinuationState | null;
}
/**
 * Only the originating provider binding, protocol and wire model can replay
 * opaque reasoning. Other invocations use the readable history instead.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ReplayOrigin".
 */
export interface ReplayOrigin {
  /**
   * Fingerprint of the configured provider identity and endpoint; no credentials.
   */
  binding: string;
  protocol: ModelProtocol;
  model: string;
}
/**
 * Continuation state for the `Anthropic` Messages protocol.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AnthropicContinuation".
 */
export interface AnthropicContinuation {
  /**
   * Opaque provider state preserved verbatim by the adapter.
   */
  opaque: {
    [k: string]: unknown;
  };
}
/**
 * One tool call issued by the current agent.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolCall".
 */
export interface ToolCall {
  /**
   * Provider/model-issued opaque correlation string, scoped to a request/publication.
   * Not a rustX global identity: canonical ownership uses `ToolCallOccurrenceRef`.
   */
  id: string;
  /**
   * Identifies a tool definition in the capability set.
   */
  tool_id: string;
  /**
   * Name of the tool at call time, sufficient for resolution together with
   * `tool_id`.
   */
  name: string;
  /**
   * Flat tool input, including any root permission metadata supplied by the model.
   */
  arguments: {
    [k: string]: unknown;
  };
  /**
   * Why the model's argument text was unusable, with a bounded fragment
   * of that text.
   *
   * When present, `arguments` is the `{}` placeholder. Replay sends only
   * the placeholder, and preflight settles the call as a failed result
   * without executing it.
   */
  arguments_error?: string | null;
}
/**
 * A refusal generated by the model.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RefusalBlock".
 */
export interface RefusalBlock {
  /**
   * The refusal explanation text.
   */
  text: string;
}
/**
 * The result of one tool call produced by the current agent.
 *
 * This block is the canonical conversation record of an execution outcome
 * and composes [`ToolExecutionResult`] as its single source of truth. For
 * `send_message`-style platform tools, the result is only the delivery
 * acceptance/rejection acknowledgment; a later reply from the recipient
 * arrives as a `UserMessageBlock` with agent provenance and is never nested
 * here.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolMessageBlock".
 */
export interface ToolMessageBlock {
  /**
   * Identifies a committed canonical message block.
   */
  id: string;
  occurrence: ToolCallOccurrenceRef1;
  /**
   * Provider/model-issued opaque correlation string, scoped to a request/publication.
   * Not a rustX global identity: canonical ownership uses `ToolCallOccurrenceRef`.
   */
  tool_call_id: string;
  /**
   * Identifies a tool definition in the capability set.
   */
  tool_id: string;
  result: ToolExecutionResult2;
}
/**
 * Exact rustX canonical ownership of a Tool call, independent of provider IDs.
 * Message identity is remapped by lineage; the canonical content position stays fixed.
 */
export interface ToolCallOccurrenceRef1 {
  /**
   * Identifies a committed canonical message block.
   */
  assistant_message_id: string;
  /**
   * A stable index identifying one content block within the ordered content
   * list of the canonical message being assembled.
   *
   * Streaming facts (text deltas, reasoning deltas, provider continuation
   * state, tool-call content) reference the block they belong to by this
   * index, so interleaved and multiple blocks remain unambiguous without
   * exposing any provider-specific block id type.
   */
  block_index: number;
}
/**
 * The normalized outcome of one tool execution.
 *
 * `ToolMessageBlock` composes this type instead of duplicating its fields,
 * keeping one source of truth for tool results.
 */
export interface ToolExecutionResult2 {
  /**
   * Accepted Todo replacements in native child admission order. Persisted
   * as message metadata, outside tool-owned model content.
   */
  todo_effects?: TodoEffect[];
  /**
   * Immutable native Workflow identity on the existing outer result.
   * Historical identity only: no execution state or continuation authority.
   * Its retention is exactly that of this result, never a separate registry.
   */
  workflow?: WorkflowToolReceipt | null;
  /**
   * Typed execution status, including unknown external outcomes.
   */
  status:
    | {
        type: 'success';
      }
    | {
        /**
         * Human-readable error message.
         */
        error: string;
        type: 'failed';
      }
    | {
        /**
         * The policy or human-readable approval reason.
         */
        reason: string;
        type: 'denied';
      }
    | {
        /**
         * Why an operation was cancelled.
         */
        reason:
          | 'user_requested'
          | 'runtime_shutdown'
          | 'parent_cancelled'
          | 'subagent_execution_deadline_exceeded';
        /**
         * Whether cancellation won before executor start or while execution
         * was already in flight.
         */
        phase: 'before_start' | 'during_execution';
        type: 'cancelled';
      }
    | {
        type: 'timed_out';
      }
    | {
        /**
         * A producer-owned diagnostic describing why certainty is
         * unavailable. It is rendered into the bounded model-facing
         * projection and is never parsed to decide semantics; the typed
         * variant itself is the certainty claim.
         */
        detail: string;
        type: 'outcome_unknown';
      };
  /**
   * Tool-owned result content.
   *
   * This content is TOOL-OWNED: [`ToolResultContent::Json`] is arbitrary
   * tool-owned structured data, and the runtime never infers semantics
   * from its property names. rustX reserves no ordinary JSON field names;
   * runtime-owned facts live in the typed fields of this struct. A
   * provider-independent, bounded model-facing representation is produced
   * by [`Self::model_facing_projection`]; producers do not append runtime
   * status or managed-output continuation text here.
   */
  content?: ToolResultContent[];
  /**
   * Execution duration in integer milliseconds (stable for persistence).
   */
  duration_ms: string;
  /**
   * Process exit code where the tool executed a process.
   */
  exit_code?: number | null;
  /**
   * Immutable managed Artifact references produced by the execution.
   */
  artifacts?: FileReference[];
  /**
   * Sealed Present deliveries, including successful child invocations retained
   * by their canonical outer result even when that outer call fails.
   */
  deliveries?: SessionFileReference[];
  /**
   * Truncation metadata where output was truncated.
   */
  truncation?: TruncationState | null;
  /**
   * Runtime-owned managed textual-output continuation metadata: where
   * the complete — or honestly partial — textual output of this result
   * lives in the conversation's managed tool-output store (Issue #86).
   * Absent for results whose output fits the model-facing content.
   *
   * This is the one typed source of truth for complete-vs-partial
   * managed output; producers never encode these facts as magic
   * properties of tool-owned JSON, and generic runtime publication code
   * consumes only this typed field, never arbitrary JSON keys.
   */
  managed_output?: ManagedOutputContinuation | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ReviewSpecification".
 */
export interface ReviewSpecification {
  instance: WorkflowNodeInstance;
  questionnaire: QuestionnaireSpecification;
}
/**
 * The node's content as the question and its actions as the options.
 */
export interface QuestionnaireSpecification {
  /**
   * Nonempty set of related blocking questions.
   */
  questions: QuestionSpecification[];
}
/**
 * One question in a questionnaire.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "QuestionSpecification".
 */
export interface QuestionSpecification {
  /**
   * Model-supplied correlation within one Ask request. Interaction routing
   * always uses the coordinator's separately allocated interaction ID.
   */
  id?: string | null;
  /**
   * The full question shown above the answer surface.
   */
  question: string;
  /**
   * The short label used by the question tab.
   */
  header: string;
  /**
   * The exact shape of a legal answer.
   */
  answer:
    | {
        /**
         * The inclusive minimum Unicode scalar count, when the producer declares one.
         */
        min_length?: number | null;
        /**
         * The inclusive maximum Unicode scalar count, when the producer declares one.
         */
        max_length?: number | null;
        /**
         * The declared text shape, when the producer declares one.
         */
        format?: TextFormat | null;
        type: 'text';
      }
    | {
        /**
         * The inclusive minimum, when the producer declares one.
         */
        minimum?: FiniteNumber | null;
        /**
         * The inclusive maximum, when the producer declares one.
         */
        maximum?: FiniteNumber | null;
        type: 'number';
      }
    | {
        /**
         * The inclusive minimum, when the producer declares one.
         */
        minimum?: (ExactInteger & ExactInteger1) | null;
        /**
         * The inclusive maximum, when the producer declares one.
         */
        maximum?: (ExactInteger & ExactInteger1) | null;
        type: 'integer';
      }
    | {
        type: 'boolean';
      }
    | {
        /**
         * Optional external destination for explicit, user-initiated navigation.
         */
        external_url?: string | null;
        /**
         * The finite declared options, addressed by index.
         */
        options: OptionSpecification[];
        /**
         * Whether a free-text answer outside the declared options is legal.
         */
        allow_custom: boolean;
        type: 'single_choice';
      }
    | {
        /**
         * The finite declared options, addressed by index.
         */
        options: OptionSpecification[];
        /**
         * The inclusive lower bound on how many options a submitted answer selects.
         */
        min_selected: number;
        /**
         * The inclusive upper bound on how many options a submitted answer selects.
         */
        max_selected: number;
        /**
         * Whether a free-text answer outside the declared options is legal.
         */
        allow_custom: boolean;
        type: 'multi_choice';
      };
}
/**
 * One authored option in a choice question.
 *
 * The label is **presentation**. A response addresses this option by its
 * zero-based position in [`SingleChoiceSpecification::options`] or
 * [`MultiChoiceSpecification::options`], so a duplicated, reserved, or forged
 * display string can never select a different underlying value.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "OptionSpecification".
 */
export interface OptionSpecification {
  /**
   * The short option label shown in the selection list.
   */
  label: string;
  /**
   * The meaning and trade-offs of the option.
   */
  description: string;
  /**
   * Optional Markdown rendered in the preview pane.
   */
  preview?: string | null;
}
/**
 * The canonical identity of the tool that asked. Durable evidence of
 * *who* asked, so an audit of an MCP elicitation names its server.
 */
export interface InteractionRequester {
  /**
   * Identifies a tool definition in the capability set.
   */
  tool_id: string;
  /**
   * The safe model-facing tool name.
   */
  tool_name: string;
  /**
   * The registry-resolved tool origin, which carries MCP server identity.
   */
  origin:
    | {
        host: {
          namespace?: string | null;
          name: string;
        };
      }
    | 'builtin'
    | {
        mcp: {
          server_id: McpServerId;
          /**
           * Workspace origin for a workspace-authored MCP definition.
           */
          source?: string | null;
          /**
           * Frozen behavior hints from the selected tool declaration.
           */
          annotations?: McpToolAnnotations | null;
          /**
           * The Agent Plugins package that generated this registration.
           *
           * A plugin registration deliberately keeps three identities apart:
           * the plugin-qualified `server_id`, the model-visible exposed name in
           * [`ToolDefinition::name`], and the original raw server/tool names the
           * MCP peer actually routes and authorizes. This field carries the last
           * two, so no consumer ever has to parse an exposed alias.
           */
          plugin?: PluginToolOrigin | null;
        };
      }
    | {
        managed_python: {
          package: string;
        };
      };
}
/**
 * Optional behavior claims made by a server in tools/list.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "McpToolAnnotations".
 */
export interface McpToolAnnotations {
  /**
   * Makes no changes.
   */
  readOnlyHint?: boolean | null;
  /**
   * May destroy or replace data.
   */
  destructiveHint?: boolean | null;
  /**
   * Repeating the same arguments has no additional effect.
   */
  idempotentHint?: boolean | null;
  /**
   * Interacts with an open set of external entities.
   */
  openWorldHint?: boolean | null;
}
/**
 * The Agent Plugins provenance and raw routing names of one generated tool.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginToolOrigin".
 */
export interface PluginToolOrigin {
  /**
   * Managed package transport verified by the plugin owner.
   */
  managed_python?: boolean;
  provenance: PluginProvenance1;
  /**
   * The original server name as the package's `mcp.json` declares it.
   */
  raw_server: string;
  /**
   * The original tool name the peer's `tools/call` routes.
   */
  raw_tool: string;
}
/**
 * The winning whole-package binding that generated this registration.
 */
export interface PluginProvenance1 {
  binding: PluginBindingKey;
  reference: PluginRef;
}
/**
 * The exact immutable facts projected to the Runtime Client.
 */
export interface QuestionnaireSpecification1 {
  /**
   * Nonempty set of related blocking questions.
   */
  questions: QuestionSpecification[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ReviewResponse".
 */
export interface ReviewResponse {
  instance: WorkflowNodeInstance;
  subject_digest: string;
  submission: QuestionnaireSubmission;
}
/**
 * Every question answered; the action is an option of the last one.
 */
export interface QuestionnaireSubmission {
  /**
   * At most one entry per answered question.
   */
  answers: QuestionnaireAnswerEntry[];
}
/**
 * One decision for one question. It carries only an index and a decision,
 * never a client-echoed copy of the request facts.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "QuestionnaireAnswerEntry".
 */
export interface QuestionnaireAnswerEntry {
  /**
   * Zero-based index into the immutable questionnaire.
   */
  question_index: number;
  /**
   * The typed decision for that question.
   */
  answer:
    | {
        type: 'text';
        value: TextAnswer;
      }
    | {
        type: 'number';
        value: NumberAnswer;
      }
    | {
        type: 'integer';
        value: IntegerAnswer;
      }
    | {
        type: 'boolean';
        value: BooleanAnswer;
      }
    | {
        type: 'option';
        value: OptionAnswer;
      }
    | {
        type: 'options';
        value: OptionsAnswer;
      }
    | {
        type: 'custom';
        value: CustomAnswer;
      };
}
/**
 * A bounded free-form text answer.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TextAnswer".
 */
export interface TextAnswer {
  /**
   * The bounded user-entered text.
   */
  value: string;
}
/**
 * A finite numeric answer, carried as canonical binary64 **text**.
 *
 * The value is a [`FiniteNumber`], the same domain the question's bounds and
 * the emitted MCP content use, so what the runtime validates is bit-identical
 * to what it sends — and the wire encoding is the value's own bits, so it is
 * bit-identical to what the client selected too. See [`FiniteNumber`] for why
 * a JSON number could not carry that identity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "NumberAnswer".
 */
export interface NumberAnswer {
  /**
   * Canonical finite binary64 bits: lowercase hex, positive zero only; no NaN or infinity.
   */
  value: string;
}
/**
 * A whole-number answer.
 *
 * The value is an [`ExactInteger`], which crosses the Runtime Client protocol
 * as canonical decimal text, so an answer above the binary64 integer frontier
 * round-trips exactly instead of being rounded by a client.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "IntegerAnswer".
 */
export interface IntegerAnswer {
  /**
   * Canonical i64 decimal text, from -9223372036854775808 through 9223372036854775807; zero is 0, never -0.
   */
  value: ('0' | string) & string;
}
/**
 * A typed boolean answer.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BooleanAnswer".
 */
export interface BooleanAnswer {
  /**
   * The canonical business value, never a `Yes`/`No` display string.
   */
  value: boolean;
}
/**
 * One declared option selected for a single-choice question.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "OptionAnswer".
 */
export interface OptionAnswer {
  /**
   * The zero-based index into the question's declared options.
   */
  option_index: number;
}
/**
 * Several declared options selected for a multi-choice question.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "OptionsAnswer".
 */
export interface OptionsAnswer {
  /**
   * Zero-based option indices in ascending canonical order.
   */
  option_indices: number[];
}
/**
 * A custom answer entered by the user.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CustomAnswer".
 */
export interface CustomAnswer {
  /**
   * The bounded user-entered answer.
   */
  answer: string;
}
/**
 * The accepted answer decisions in question order.
 */
export interface QuestionnaireSubmission1 {
  /**
   * At most one entry per answered question.
   */
  answers: QuestionnaireAnswerEntry[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientDeliveryHead".
 */
export interface RuntimeClientDeliveryHead {
  domain: string;
  total: string;
  /**
   * @maxItems 8
   */
  items:
    | []
    | [RuntimeClientDeliveryItem]
    | [RuntimeClientDeliveryItem, RuntimeClientDeliveryItem]
    | [RuntimeClientDeliveryItem, RuntimeClientDeliveryItem, RuntimeClientDeliveryItem]
    | [
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem
      ]
    | [
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem
      ]
    | [
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem
      ]
    | [
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem
      ]
    | [
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem,
        RuntimeClientDeliveryItem
      ];
  next_offset?: number | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientDeliveryItem".
 */
export interface RuntimeClientDeliveryItem {
  index: number;
  locator: CanonicalContentLocator;
  file?: SessionFileReference | null;
  metadata_deferred: boolean;
  encoded_bytes: string;
  metadata_domain: string;
}
/**
 * The typed semantic summary of one actual configuration commit.
 *
 * Recorded once per commit that changed something; never for preparation,
 * a file notification or a commit with no effective semantic change. It
 * names what changed, not the bodies: the exact prompt and Tool schemas a
 * request used remain in that request's own immutable snapshot.
 */
export interface ConfigurationChange1 {
  reason: ConfigurationChangeReason;
  /**
   * The Session binding revision this commit replaced.
   */
  previous_binding_revision: string;
  /**
   * The Session binding revision this commit installed.
   */
  binding_revision: string;
  /**
   * The changed domains, in their stable order.
   */
  domains: ConfigurationDomain[];
  tools: NamedChanges;
  skills: NamedChanges;
  /**
   * The byte length of the effective system instructions this commit
   * installed. The fact retains them exactly, readable in bounded ranges
   * even when no request ever used them.
   */
  instructions_bytes: string;
  /**
   * The byte length of the retained JSON catalog of every Tool and Skill
   * this commit added, changed or removed, with their before and after
   * states.
   */
  catalog_bytes: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ObservedTurnIdentity".
 */
export interface ObservedTurnIdentity {
  conversation_id: ConversationId;
  attempt_id?: AttemptId | null;
  attempt_id_source?: AttemptIdentitySource | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientContextOccupancy".
 */
export interface RuntimeClientContextOccupancy {
  estimated: boolean;
  input_tokens: string;
  context_window_tokens: string;
  model?: string | null;
  model_deferred: boolean;
  /**
   * Exact selected-field domain, read with the occupancy's captured checkpoint cut.
   */
  model_source?: string | null;
  breakdown: ContextBreakdown;
}
/**
 * Where one request's measured input went, priced by the provider-neutral
 * `ceil(bytes / 4)` estimate. System prompt and Tool definitions are priced
 * heuristically; messages are the remainder of the measured or estimated total.
 * The parts sum to that total unless the component estimates alone exceed it.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ContextBreakdown".
 */
export interface ContextBreakdown {
  system_tokens: string;
  tool_tokens: string;
  message_tokens: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CheckpointPage".
 */
export interface CheckpointPage {
  /**
   * Nested advancing domain frontiers represented by this exact page cut.
   */
  collections?: CollectionFrontier[];
  cursor: RuntimeClientCursor;
  read_cut: CheckpointReadCut;
  domain: string;
  total: string;
  items: CheckpointPageItem[];
  next_offset?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ObservedTurnPage".
 */
export interface ObservedTurnPage {
  cut: ConversationReadCut;
  total: string;
  offset: number;
  /**
   * @maxItems 64
   */
  turns: ObservedTurn[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ObservedTurn".
 */
export interface ObservedTurn {
  id: ObservedTurnIdentity;
  ordinal: number;
  cursor?: TranscriptCursor | null;
  prompt: string;
  response: string;
}
/**
 * A Job never includes its invocation arguments or result body in a listing.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "JobSnapshot".
 */
export interface JobSnapshot {
  /**
   * The handle accepted by `job_output` and `job_kill`.
   */
  id: string;
  owner_agent_id: AgentId;
  kind: string;
  label: string;
  status: JobStatus;
  started_at?: string | null;
  finished_at?: string | null;
  exit_code?: number | null;
  signal?: string | null;
  full_output_path?: string | null;
  detail?: string | null;
}
/**
 * A repeatable observation of the current log. Only this observation can time out.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "JobOutput".
 */
export interface JobOutput {
  job: JobSnapshot;
  output: string;
  truncated: boolean;
  timed_out: boolean;
  full_output_path?: string | null;
  full_output_error?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "JobKill".
 */
export interface JobKill {
  job: JobSnapshot;
  outcome: JobKillOutcome;
}
/**
 * One newest-first Job page. Membership is fixed across continuations,
 * while each row observes lifecycle and result at this page's read.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientJobPage".
 */
export interface RuntimeClientJobPage {
  jobs: RuntimeClientJob[];
  returned: number;
  matched: string;
  limit: number;
  truncated: boolean;
  next_cursor?: string | null;
}
/**
 * The external background execution read model.
 *
 * Projected from the authoritative [`ConversationBackgroundRegistry`](crate::tools::background::ConversationBackgroundRegistry); the
 * container shape belongs to the Runtime Client protocol while the
 * lifecycle, progress, and result leaf types are stable runtime-owned
 * value contracts. No internal task handles or process ids ever appear.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientJob".
 */
export interface RuntimeClientJob {
  deferred_fields?: string[][];
  /**
   * Native Bash presentation, derived from the canonical invocation.
   */
  bash?: BashPresentation | null;
  /**
   * The detached runtime execution identity.
   */
  job_id: string;
  /**
   * Session handle for supervised output and stop operations.
   */
  handle: string;
  /**
   * The canonical tool identity.
   */
  tool_id?: ToolId | null;
  /**
   * The model-facing tool name.
   */
  tool_name: string;
  /**
   * The authoritative lifecycle state.
   */
  state:
    | 'starting'
    | 'running'
    | 'cancelling'
    | 'publishing_terminal'
    | 'succeeded'
    | 'failed'
    | 'denied'
    | 'cancelled'
    | 'timed_out'
    | 'outcome_unknown';
  /**
   * The latest bounded progress, when any was reported.
   */
  progress?: ToolProgress | null;
  /**
   * The bounded terminal result, when terminal.
   */
  result?: ToolExecutionResult | null;
}
/**
 * Presentation metadata derived from canonical native Bash arguments.
 * Command remains the authoritative execution fact.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BashPresentation".
 */
export interface BashPresentation {
  command: string;
  description?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientCheckpoint".
 */
export interface RuntimeClientCheckpoint {
  snapshot: RuntimeClientSnapshot;
  cursor: RuntimeClientCursor;
  read_cut: CheckpointReadCut;
  content: ContentBinding[];
  collections: CollectionFrontier[];
}
/**
 * The authoritative Runtime Client snapshot of one conversation runtime.
 *
 * Every section is a deterministic projection of one authoritative
 * runtime owner. The shape belongs to the Runtime Client protocol: internal
 * snapshot types are projected into these external DTOs, never exposed
 * directly.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientSnapshot".
 */
export interface RuntimeClientSnapshot {
  settings_evidence: SettingsEvidence;
  /**
   * The frozen effective native Agent Extension composition of the Agent
   * runtime this snapshot projects (Issue #256).
   *
   * This is the composition the attached runtime is *already executing
   * against*, read from the extension owners it materialized — the value
   * frozen at `LocalConversationCore::compose` for a root, and the value
   * carried in `ResolvedSubagentSpec::extensions` for a Subagent child.
   * Nothing on this path rereads `rustx.toml`, project or host
   * configuration, a role document, a `ProspectiveSessionConfig`, or the latest
   * `RuntimeResourceSnapshot`, and nothing infers it from Agent Status
   * observations, context messages, or the Event Journal. It is therefore
   * deliberately distinct from `rustx config show --sources`, which
   * describes a *prospective next launch* and may legitimately disagree
   * after a configuration edit.
   *
   * `None` means no authoritative Agent composition is available to
   * project — historical-only durable inspection. It is never filled from
   * current disk configuration or built-in defaults. Inside the value,
   * `agent_status: None` is the separate fact that the extension is not
   * part of this Agent's composition at all.
   */
  effective_plugins?: EffectivePlugins | null;
  workflows: WorkflowSnapshot;
  /**
   * The conversation this snapshot belongs to.
   */
  conversation_id: string;
  /**
   * Whether runtime drain has begun and new inbound admission is closed.
   * The correlated shutdown response resolves only after quiescence.
   */
  shutting_down: boolean;
  /**
   * The runtime-wide execution-permission mode.
   *
   * Modes are built into Rust and are not extensible through TOML presets.
   * Changing mode never changes Tool Registry membership, model-facing names,
   * tool Schema, MCP discovery, or capability selection.
   */
  effective_approval_mode: 'plan' | 'automatic' | 'full_access';
  /**
   * The runtime's durable-authority failure, when it has entered the
   * explicit degraded state. While set, no new durable admission/execution
   * work may begin.
   */
  durability_failure?: RuntimeDurabilityFailure | null;
  /**
   * The client projection of canonical Message Ledger observations.
   *
   * It is repaired from the native durable authority at bootstrap and
   * from committed observations while live; it is never independently
   * mutable or recovery input. A restarted projection contains the
   * current Surface working set, while historical Ledger pages remain
   * available through `ConversationStore` APIs.
   */
  messages: MessageBlock[];
  message_descriptors: RuntimeClientMessageDescriptor[];
  transcript: RuntimeClientTranscriptPage1;
  trace: TracePage1;
  /**
   * Lifecycle repairs for explicitly requested loaded Trace identities.
   *
   * @maxItems 512
   */
  trace_updates: TraceLifecycle[];
  /**
   * The current/latest attempt view, when any attempt exists.
   */
  attempt?: RuntimeClientAttempt | null;
  inbound: InboundDiagnostics;
  /**
   * Live process-owned native interaction requests. This is projection
   * state, never durable recovery input or client-owned truth.
   */
  pending_interactions?: RuntimeClientInteractionHeader[];
  /**
   * All background executions in execution allocation order, including
   * terminal records retained by the authoritative registry.
   */
  jobs?: RuntimeClientJob[];
  /**
   * Durable child Agents in creation order. Repeated activations replace
   * the same Agent row; activation history remains in the Event Journal.
   */
  agents?: RuntimeClientAgent[];
  /**
   * The bounded newest window of composed Agent Status observations, in
   * runtime composition order (oldest first).
   *
   * This is a **list, not a latest value**: a composed status is a
   * historical fact of the conversation, and a later attempt neither
   * retracts nor relocates an earlier one. A client that wants "the
   * latest" takes the last element; it never needs a second field that
   * could disagree with this order.
   *
   * The window is bounded by [`AGENT_STATUS_WINDOW`], and that bound is
   * owned **here, in the projection, and nowhere else**. A client folding
   * [`RuntimeClientEvent::AgentStatusComposed`](super::RuntimeClientEvent)
   * incrementally never applies a retention rule of its own: each event
   * carries the eviction this exact projection transition performed, so
   * the fold reproduces the window rather than re-deciding it. Two
   * retention owners would be two policies, and after the bound was
   * crossed a snapshot repair would silently drop compositions a
   * continuously subscribed client still believed in.
   *
   * The canonical Agent Status Context message is request-scoped model
   * history and never enters the durable transcript, so unlike a
   * transcript page this window cannot be paged backwards: a composition
   * older than the window is simply no longer projected. Like `attempt`
   * and `context`, it describes the live runtime and starts empty on a
   * fresh runtime.
   */
  statuses?: AgentStatusView[];
  context?: RuntimeClientContextView;
  capabilities: CapabilityView;
  resources?: RuntimeClientResourcesView;
  /**
   * The redacted session model state: the authoritative *desired*
   * configuration and its resolution.
   *
   * This is deliberately distinct from
   * [`RuntimeClientAttempt::model`], which is the immutable snapshot an
   * already-admitted attempt froze. While an attempt on model A runs and
   * the session has been switched to model B, this section truthfully
   * shows B and the attempt section truthfully shows A.
   *
   * No credential, adapter object, provider HTTP client, or
   * synchronization identity appears here.
   * Absent when no live Session model authority exists (historical inspection).
   */
  model?: SessionModelView | null;
  /**
   * Admission availability remains explicit when growing model details are deferred.
   */
  model_status?: RuntimeClientModelStatus | null;
  /**
   * The conversation's task list, as of the newest committed `todo`
   * result — present exactly when this runtime composes the **Todo**
   * Agent Extension (Issue #259).
   *
   * This is a **projection of canonical history, not a second
   * authority**: the runtime derives it from exactly the tool results the
   * Ledger holds, the same fact the runtime's own
   * `ConversationTodoList` is rebuilt from, so the two can never
   * disagree.
   *
   * It is carried here rather than left for a client to scan out of the
   * transcript because a client holds only a bounded newest page of that
   * transcript. A conversation that committed a page or more of messages
   * after its last `todo` result would otherwise attach with no list at
   * all, and would appear to have none until the reader happened to page
   * far enough back — while the runtime, reading the whole Ledger, still
   * had one.
   *
   * A conversation that never called `todo` carries the empty list.
   *
   * `None` is a different fact and must render differently: this runtime
   * composes no Todo extension, so there is no current task list to show
   * at all. Canonical history may still contain `todo` calls and results
   * from a launch that did compose it; those remain renderable as
   * *transcript history* and must not be folded back into a current panel.
   */
  todos?: TodoSnapshot | null;
  /**
   * Durable Goal read model at this projection cursor; absent when the
   * extension is not composed. Journal facts never reconstruct it.
   */
  goal?: RuntimeClientGoalView | null;
}
/**
 * The frozen effective native Agent Extension composition of the Agent
 * runtime this snapshot projects (Issue #256).
 *
 * This is a **projection of the attached runtime's own composition**, never
 * a reread of authoring configuration. It is closed and typed — one named
 * member per native extension — so the vocabulary grows only when a native
 * extension is deliberately added to it. There is no map, no
 * `serde_json::Value`, no plugin descriptor, and no dynamic registry view.
 *
 * Two different nullabilities meet on this path and must not be confused:
 *
 * - the snapshot's `effective_plugins` is `None` when there is no
 *   authoritative Agent composition to project at all — historical-only
 *   durable inspection. It is never filled from disk, built-in defaults,
 *   or the latest runtime configuration;
 * - `agent_status` inside it is `None` when the extension is **not part of
 *   this Agent's composition**. That is a different fact from "composed,
 *   with both contributors switched off", which is
 *   `Some(EffectiveAgentStatusExtension { time: disabled, background:
 *   disabled })`.
 *
 * It is also independent of whether any Agent Status was actually composed
 * for a step: a runtime with the extension enabled and no eligible status
 * contribution yet still reports `Some(..)`. Observations describe steps;
 * this describes the composition.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EffectivePlugins".
 */
export interface EffectivePlugins {
  /**
   * The composed Agent Status extension, or `None` when this Agent
   * composes no Agent Status at all.
   */
  agent_status?: EffectiveAgentStatusExtension | null;
  /**
   * The composed Todo extension, or `None` when this Agent composes no
   * Todo at all (Issue #259).
   *
   * This is the authoritative answer to "does this runtime have a current
   * task list, a `todo` Tool, and a Todo panel?" — and it is the only
   * authoritative answer. A client must not infer it from the presence of
   * `todo` results in the transcript, which are historical facts of the
   * conversation rather than facts about the runtime attached to it.
   */
  todo?: EffectiveTodoExtension | null;
  /**
   * Root Goal capability, frozen for this launch.
   */
  goal?: ToolExtensionConfig | null;
}
/**
 * The frozen contributor configuration of a composed Agent Status extension.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EffectiveAgentStatusExtension".
 */
export interface EffectiveAgentStatusExtension {
  time: EffectiveTimeStatus;
  background: EffectiveBackgroundStatus;
}
/**
 * The frozen Time contributor of a composed Agent Status extension.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EffectiveTimeStatus".
 */
export interface EffectiveTimeStatus {
  enabled: boolean;
  /**
   * The IANA timezone frozen for this composition, or `None` when none was
   * configured. `None` is "no explicit timezone", not "UTC".
   */
  timezone?: string | null;
}
/**
 * The frozen Background contributor of a composed Agent Status extension.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EffectiveBackgroundStatus".
 */
export interface EffectiveBackgroundStatus {
  enabled: boolean;
}
/**
 * The frozen Todo extension of a composition that includes it.
 *
 * It carries no field: Todo has no contributor configuration, so being
 * composed is the whole fact. It is a struct rather than a bare `bool`
 * because the vocabulary is closed and typed, and because a later
 * contributor would be added here rather than by changing the shape of the
 * value clients already parse.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EffectiveTodoExtension".
 */
export interface EffectiveTodoExtension {}
/**
 * Presence represents domain composition. Omission retains the owning group's default.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolExtensionConfig".
 */
export interface ToolExtensionConfig {
  exposure?: ToolExposure | null;
}
/**
 * Bounded native Workflow state, never reconstructed from the journal.
 */
export interface WorkflowSnapshot {
  revision: string;
  runs: WorkflowRunView[];
  omitted_runs: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowRunView".
 */
export interface WorkflowRunView {
  deadline?: WorkflowDeadline | null;
  id: WorkflowRunId;
  workflow_id: WorkflowId;
  program_digest: string;
  resource_revision: RuntimeResourceRevision;
  tool_call_id?: ToolCallId | null;
  state: WorkflowState;
  instances: WorkflowInstanceView[];
  omitted_instances: number;
  steps_consumed: number;
  steps_max: number;
  agents_consumed: number;
  model_calls_consumed: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowInstanceView".
 */
export interface WorkflowInstanceView {
  /**
   * One-based run admission order. Block rows have no ordinal. Retained
   * nodes keep their position when earlier finished nodes are evicted.
   */
  admission?: number | null;
  block: WorkflowBlockInstance;
  node?: string | null;
  visit?: number | null;
  kind: WorkflowNodeKind;
  state: WorkflowState;
  child?: SubagentId | null;
  /**
   * Exact read-only child identity; never grants durable Agent controls.
   */
  child_agent_id?: AgentId | null;
  invocation?: ToolInvocationId | null;
  bash_deadline?: BashDeadline | null;
  tool_id?: ToolId | null;
  /**
   * Logical Auxiliary identity only; prompts and output stay with their owners.
   */
  auxiliary_call_id?: AuxiliaryCallId | null;
  interaction?: InteractionRef | null;
  iteration?: number | null;
  iterations_max?: number | null;
  loop_exit?: WorkflowLoopExit | null;
  checks_passed?: boolean | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BashDeadline".
 */
export interface BashDeadline {
  source: BashDeadlineSource;
  effective_millis: string;
}
/**
 * The root-facing address of a conversation-local interaction.
 *
 * `InteractionId` is allocated inside one conversation/attempt domain and is
 * intentionally not globally unique. The pair is the only identity that
 * crosses a Runtime Client or parent/child routing boundary.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InteractionRef".
 */
export interface InteractionRef {
  /**
   * The conversation-owned semantic interaction domain.
   */
  conversation_id: string;
  /**
   * The interaction identity allocated by that conversation's coordinator.
   */
  interaction_id: string;
}
/**
 * The client-visible durable-authority failure state of a conversation
 * runtime (Issue #63).
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeDurabilityFailure".
 */
export interface RuntimeDurabilityFailure {
  /**
   * The operation that failed persistently.
   */
  operation: string;
  /**
   * The human-readable failure diagnostic.
   */
  diagnostic: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientMessageDescriptor".
 */
export interface RuntimeClientMessageDescriptor {
  peer?: RuntimeClientPeer | null;
  source_label?: string | null;
  agent_id?: AgentId | null;
  input_id?: string | null;
  inbound?: RuntimeClientInboundReceipt | null;
  deliveries?: RuntimeClientDeliveryHead | null;
  identity?: MessageId | null;
  locator: CanonicalContentLocator;
  role: string;
  kind: string;
  block_count: string;
  tool_call_count: string;
  /**
   * Finite native Tool occurrences; remaining calls use the advertised frontier.
   */
  tool_calls: ForegroundToolExecution[];
  turn_process?: TurnProcessView | null;
  completed_response?: CompletedResponseView | null;
  content: ContentBinding[];
  collections: CollectionFrontier[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientPeer".
 */
export interface RuntimeClientPeer {
  session_id: string;
  name: string;
}
/**
 * One bounded newest-or-older page of derived transcript history.
 */
export interface RuntimeClientTranscriptPage1 {
  /**
   * Logical model steps and retained drafts at the page Journal cut.
   */
  model_recovery?: ModelRecoveryView | null;
  /**
   * The exact native source cut from which bodies and evidence were read.
   */
  source_cut?: ObservationReadCut | null;
  /**
   * Deferred bytes remain explicitly recoverable on older historical pages.
   */
  content?: ContentBinding[];
  collections?: CollectionFrontier[];
  /**
   * Native items whose structural display requires bounded further reading.
   */
  deferred_entries?: CheckpointPageItem[];
  /**
   * Last native transcript position inherited by this lineage; zero for an empty prefix.
   */
  inherited_through?: RuntimeClientTranscriptCursor | null;
  /**
   * Native whole-conversation totals, independent of this page.
   */
  statistics?: ConversationStatistics | null;
  /**
   * Items in chronological order within this page.
   */
  entries?: RuntimeClientTranscriptEntry[];
  /**
   * The exclusive cursor for the next older page.
   */
  next_cursor?: RuntimeClientTranscriptCursor | null;
}
/**
 * One finite page of bounded summary records, oldest first.
 */
export interface TracePage1 {
  read_cut?: CheckpointReadCut | null;
  /**
   * Current-cut repairs for explicitly requested loaded identities.
   */
  updates?: TraceLifecycle[];
  records: TraceRecord[];
  /**
   * Cuts owned by records that belong to an ancestor segment. A record not
   * named here resolves through `read_cut`.
   */
  record_cuts?: {
    [k: string]: CheckpointReadCut;
  };
  next_cursor?: TraceCursor | null;
}
/**
 * The external attempt view of the Runtime Client projection.
 *
 * The view folds attempt lifecycle, turn progress, in-flight agent
 * output, and foreground tool execution into one structured read model.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientAttempt".
 */
export interface RuntimeClientAttempt {
  /**
   * Exact inline display identity, when bounded.
   */
  attempt_id?: AttemptId | null;
  /**
   * Original native owner evidence when the inline alias is deferred.
   */
  attempt_id_source?: AttemptIdentitySource | null;
  /**
   * The externally meaningful attempt phase.
   */
  phase:
    | {
        type: 'incomplete';
      }
    | {
        type: 'admitted';
      }
    | {
        type: 'running';
      }
    | {
        /**
         * The platform-level terminal settlement.
         */
        outcome:
          | {
              /**
               * The normalized finish reason.
               */
              finish_reason:
                | {
                    type: 'stop';
                  }
                | {
                    type: 'tool_calls';
                  }
                | {
                    type: 'length';
                  }
                | {
                    type: 'content_filter';
                  }
                | {
                    type: 'refusal';
                  }
                | {
                    /**
                     * The original provider reason, preserved for diagnostics.
                     */
                    reason: string;
                    type: 'other';
                  };
              /**
               * The original reason exceeds its finite inline preview.
               */
              finish_reason_deferred?: boolean;
              /**
               * Exact allowlisted reason bytes at the published native cut.
               */
              finish_reason_source?: JournalFieldRef | null;
              type: 'completed';
            }
          | {
              /**
               * Why an operation was cancelled.
               */
              reason:
                | 'user_requested'
                | 'runtime_shutdown'
                | 'parent_cancelled'
                | 'subagent_execution_deadline_exceeded';
              type: 'cancelled';
            }
          | {
              type: 'timed_out';
            }
          | {
              /**
               * Which limit was exceeded.
               */
              limit: 'max_turns' | 'max_tool_calls' | 'max_runtime_seconds';
              type: 'limit_exceeded';
            }
          | {
              /**
               * The normalized client-visible failure of one attempt.
               *
               * This is the external projection of the internal [`AttemptFailure`](rustx_types::events::types::AttemptFailure): provider-specific fields
               * (such as the raw provider error code) never appear here.
               */
              error:
                | {
                    /**
                     * Error classes the runtime distinguishes for retry/termination decisions.
                     * Provider SDK error structs never cross this boundary.
                     */
                    kind:
                      | 'invalid_request'
                      | 'authentication'
                      | 'rate_limit'
                      | 'timeout'
                      | 'transport'
                      | 'provider_error'
                      | 'context_window_exceeded'
                      | 'cancelled'
                      | 'unsupported'
                      | 'native_format_unsupported'
                      | 'structured_output_contract_violation'
                      | 'malformed_tool_proposal'
                      | 'generation_degenerated'
                      | 'generation_budget_exceeded';
                    /**
                     * The normalized human-readable message.
                     */
                    message: string;
                    /**
                     * The retry hint, when the provider reported one.
                     */
                    retry_after_ms?: string | null;
                    type: 'model';
                  }
                | {
                    /**
                     * The normalized runtime error.
                     */
                    error:
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'internal';
                        }
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'invalid_state';
                        }
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'unsupported';
                        }
                      | {
                          type: 'missing_workflow_output';
                        }
                      | {
                          /**
                           * The consecutive malformed tool batches that ended the attempt.
                           */
                          batches: number;
                          type: 'malformed_tool_call_limit';
                        }
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'durable_store';
                        }
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'contract_violation';
                        }
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'context_preparation_failed';
                        }
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'context_compaction_failed';
                        }
                      | {
                          /**
                           * The policy's bounded rejection reason.
                           */
                          reason: string;
                          type: 'pre_step_rejected';
                        }
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'pre_step_policy_failed';
                        }
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'tool_result_observation_failed';
                        }
                      | {
                          /**
                           * The bounded recovery diagnostic: which durable evidence settled
                           * the attempt and what remained indeterminate.
                           */
                          message: string;
                          type: 'restart_interrupted';
                        }
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'deferred_context_rejected';
                        };
                    type: 'runtime';
                  };
              /**
               * The normalized diagnostic exceeds its finite inline preview.
               */
              error_deferred?: boolean;
              /**
               * Normalized diagnostic source; never a raw provider error.
               */
              error_source?: JournalFieldRef | null;
              type: 'failed';
            };
        type: 'settled';
      };
  /**
   * The number of completed turns.
   */
  turn: number;
  /**
   * The latest normalized usage of a completed model request, when any.
   */
  last_usage?: ModelUsage | null;
  /**
   * The in-flight Assistant output, when a message is streaming: enough
   * accumulated state to repair every client-visible streaming effect.
   */
  in_flight?: InFlightAssistantMessage | null;
  /**
   * The foreground tool executions of the attempt in call-assembly
   * order.
   */
  foreground?: ForegroundToolExecution[];
  /**
   * The immutable model snapshot this attempt was admitted with.
   *
   * A client never has to infer "which model is this attempt actually
   * using" from event ordering: the answer is here for the attempt's
   * whole lifetime, even after the session moved on to another model.
   */
  model?: AttemptModelView | null;
  /**
   * Unavailable for history lacking native admission evidence. Never derived from current resources.
   */
  execution_settings?: AdmittedSettings | null;
}
/**
 * The accumulated in-flight output of one streaming Assistant message.
 *
 * A checkpoint carries bounded previews and exact publication frontiers.
 * Clients recover deferred bytes from those native references, independently
 * of advancing their Applied Cursor through complete display transitions.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InFlightAssistantMessage".
 */
export interface InFlightAssistantMessage {
  /**
   * Exact request generation while output streams.
   */
  request_id?: RequestId | null;
  /**
   * Identifies a committed canonical message block.
   */
  message_id: string;
  /**
   * The ordered content blocks assembled so far.
   */
  blocks?: InFlightBlock[];
}
/**
 * The redacted client-facing projection of one attempt's frozen model
 * snapshot.
 *
 * This is what makes "session desired model = B, running attempt model = A"
 * unambiguous without a client inferring anything from event ordering.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AttemptModelView".
 */
export interface AttemptModelView {
  primary: ModelInvocationView;
  /**
   * The attempt's frozen summary policy.
   */
  summary:
    | {
        effective: ModelInvocationView1;
        mode: 'session';
      }
    | {
        effective: ModelInvocationView2;
        mode: 'explicit';
      };
}
/**
 * The attempt's frozen primary invocation.
 */
export interface ModelInvocationView {
  /**
   * A fully qualified `provider/model` catalog reference.
   */
  model: string;
  /**
   * The model interaction protocol an adapter must speak.
   */
  protocol: 'openai_chat_completions' | 'openai_responses' | 'anthropic_messages';
  /**
   * The model's context window in tokens.
   */
  contextWindow: number;
  /**
   * The model's configured maximum output tokens.
   */
  modelMaxOutputTokens: number;
  /**
   * The effective output budget.
   */
  maxOutputTokens: number;
  /**
   * The selected Model Profile, when the model declares any.
   */
  profile?: ModelProfileId | null;
  /**
   * The effective opaque provider request parameters.
   */
  requestParams?: {
    [k: string]: unknown;
  };
  capabilities: ModelCapabilities;
  declaredCapabilities: ModelCapabilities1;
}
/**
 * The effective capabilities.
 */
export interface ModelCapabilities {
  /**
   * Request-only limits declared by this provider/model binding.
   */
  imageBudget?: ImageRequestBudget | null;
  /**
   * The accepted input modalities.
   */
  inputModalities: Modality[];
  /**
   * The produced output modalities.
   */
  outputModalities: Modality[];
  /**
   * Native API-enforced JSON Schema output for this model, endpoint and protocol.
   * An omitted claim is conservative; ordinary text requests never opt in implicitly.
   */
  jsonSchemaOutput?: boolean;
}
/**
 * The raw capabilities the catalog claims, for clients that want to
 * explain why an effective capability is absent.
 */
export interface ModelCapabilities1 {
  /**
   * Request-only limits declared by this provider/model binding.
   */
  imageBudget?: ImageRequestBudget | null;
  /**
   * The accepted input modalities.
   */
  inputModalities: Modality[];
  /**
   * The produced output modalities.
   */
  outputModalities: Modality[];
  /**
   * Native API-enforced JSON Schema output for this model, endpoint and protocol.
   * An omitted claim is conservative; ordinary text requests never opt in implicitly.
   */
  jsonSchemaOutput?: boolean;
}
/**
 * The concrete auxiliary invocation.
 */
export interface ModelInvocationView1 {
  /**
   * A fully qualified `provider/model` catalog reference.
   */
  model: string;
  /**
   * The model interaction protocol an adapter must speak.
   */
  protocol: 'openai_chat_completions' | 'openai_responses' | 'anthropic_messages';
  /**
   * The model's context window in tokens.
   */
  contextWindow: number;
  /**
   * The model's configured maximum output tokens.
   */
  modelMaxOutputTokens: number;
  /**
   * The effective output budget.
   */
  maxOutputTokens: number;
  /**
   * The selected Model Profile, when the model declares any.
   */
  profile?: ModelProfileId | null;
  /**
   * The effective opaque provider request parameters.
   */
  requestParams?: {
    [k: string]: unknown;
  };
  capabilities: ModelCapabilities;
  declaredCapabilities: ModelCapabilities1;
}
/**
 * The concrete auxiliary invocation.
 */
export interface ModelInvocationView2 {
  /**
   * A fully qualified `provider/model` catalog reference.
   */
  model: string;
  /**
   * The model interaction protocol an adapter must speak.
   */
  protocol: 'openai_chat_completions' | 'openai_responses' | 'anthropic_messages';
  /**
   * The model's context window in tokens.
   */
  contextWindow: number;
  /**
   * The model's configured maximum output tokens.
   */
  modelMaxOutputTokens: number;
  /**
   * The effective output budget.
   */
  maxOutputTokens: number;
  /**
   * The selected Model Profile, when the model declares any.
   */
  profile?: ModelProfileId | null;
  /**
   * The effective opaque provider request parameters.
   */
  requestParams?: {
    [k: string]: unknown;
  };
  capabilities: ModelCapabilities;
  declaredCapabilities: ModelCapabilities1;
}
/**
 * Facts frozen together with the attempt model under native admission.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AdmittedSettings".
 */
export interface AdmittedSettings {
  resource_revision: RuntimeResourceRevision;
  approval_mode: ExecutionPermissionMode;
}
/**
 * The inbound mailbox diagnostics (pending items and the latest
 * finite drain observation).
 */
export interface InboundDiagnostics {
  /**
   * The currently pending inbound items in runtime-assigned inbound
   * sequence order.
   */
  pending?: InboundItemView[];
  /**
   * Bounded Followup head in native admission order.
   */
  followups?: InboundItemView[];
  /**
   * Total pending Followups, including those outside the head.
   */
  followup_total?: string;
  /**
   * The latest observed finite drain boundary, when any drain occurred.
   */
  last_drain?: InboundDrainView | null;
}
/**
 * One pending inbound item of the diagnostics view.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InboundItemView".
 */
export interface InboundItemView {
  delivery?: ProducerDelivery | null;
  /**
   * Native compare-and-set revision.
   */
  revision: string;
  /**
   * A conversation-scoped inbound sequence number.
   *
   * The sequence identifies one item of the conversation's inbound ordering
   * domain. It is **not**
   * [`RuntimeEventEnvelope`](rustx_types::events::types::RuntimeEventEnvelope)`::sequence`
   * and is never allocated from the Event Journal sequence; the durable
   * Pending Inbound Inbox owns allocation, and the first successful
   * acceptance of a conversation receives `1`.
   */
  sequence: string;
  /**
   * The bounded native header defers part of its authoritative message.
   */
  deferred?: boolean;
  /**
   * Original public app-server input id, projected only from durable
   * correlation `app-server:<id>`. Absent for every other producer.
   */
  input_id?: string | null;
  message: UserMessageBlock1;
}
/**
 * Durable native trigger and its producer-local retry identity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ProducerDelivery".
 */
export interface ProducerDelivery {
  trigger: ProducerTrigger;
  correlation?: string | null;
}
/**
 * Inbound information supplied to the current agent.
 *
 * A `UserMessageBlock` does not necessarily mean a human spoke: it is the
 * canonical home for anything inbound, including messages from other agents
 * (with [`UserSource::Agent`] provenance). Compaction summaries instead belong
 * to immutable model-context checkpoints. An inbound block
 * must never become `AssistantMessageBlock` or `ToolMessageBlock`, which are
 * reserved for output and actions of the current agent.
 */
export interface UserMessageBlock1 {
  /**
   * Identifies a committed canonical message block.
   */
  id: string;
  /**
   * The inbound content.
   */
  content: UserContentBlock[];
  /**
   * Provenance: who supplied the inbound information.
   */
  source:
    | 'human'
    | {
        agent: {
          /**
           * Identifies an Agent independently of its finite activations.
           * For a continuable child, this is the durable Agent-domain identity of
           * its child Conversation and remains unchanged across resume.
           */
          agent_id: string;
        };
      }
    | {
        session: {
          session_id: string;
          name: string;
        };
      }
    | 'fleet'
    | 'external_system'
    | 'runtime'
    | {
        extension: {
          /**
           * The stable logical key of one certified extension.
           *
           * Package/content attestation is intentionally not part of this type.  A
           * package may be upgraded while preserving its logical ordering identity;
           * the assembly generation records the attestation separately.
           */
          contributor: string;
        };
      };
  /**
   * Typed kind of inbound information.
   */
  kind?:
    | 'actionable'
    | 'inject'
    | 'required_result'
    | 'queued_message'
    | {
        goal_continuation: GoalRef;
      }
    | 'message'
    | {
        context: ContextKind;
      };
  /**
   * The persisted UTC instant associated with the inbound message, when
   * the producer supplied one.
   *
   * An ordinary asynchronously delivered inbound message
   * ([`InboundKind::Message`]) carries the persisted instant of its
   * delivery; the producer supplies the original timestamp explicitly and
   * no wall-clock time is fabricated. Messages without a producer timestamp
   * remain representable: the field
   * defaults to `None` on deserialization and is omitted from the
   * canonical encoding while absent.
   */
  timestamp?: string | null;
}
/**
 * The latest observed finite drain boundary.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InboundDrainView".
 */
export interface InboundDrainView {
  /**
   * A conversation-scoped inbound sequence number.
   *
   * The sequence identifies one item of the conversation's inbound ordering
   * domain. It is **not**
   * [`RuntimeEventEnvelope`](rustx_types::events::types::RuntimeEventEnvelope)`::sequence`
   * and is never allocated from the Event Journal sequence; the durable
   * Pending Inbound Inbox owns allocation, and the first successful
   * acceptance of a conversation receives `1`.
   */
  watermark: string;
  /**
   * The number of drained items.
   */
  count: number;
}
/**
 * Finite display identity of an actionable native request. A missing body is
 * an explicit deferred source, never an empty or reconstructed Questionnaire.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientInteractionHeader".
 */
export interface RuntimeClientInteractionHeader {
  /**
   * Exact native source offset, stable for this pending lifetime.
   */
  source_offset: number;
  interaction: InteractionRef;
  source: InteractionSource;
  request_id: InteractionId;
  conversation_id: ConversationId;
  execution: InteractionExecution;
  kind: RuntimeClientInteractionKind;
  approval?: RuntimeClientApprovalSummary | null;
  body?: InteractionRequest | null;
  body_complete: boolean;
  workflow_node?: WorkflowNodeInstance | null;
  workflow_node_deferred: boolean;
  workflow_node_path?: string[] | null;
}
/**
 * Finite decision metadata; business arguments remain an exact deferred native source.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientApprovalSummary".
 */
export interface RuntimeClientApprovalSummary {
  tool_id?: ToolId | null;
  tool_name: string;
  reason: string;
  mode: ToolInvocationMode;
  approval_mode: ExecutionPermissionMode;
  elevation_reason?: string | null;
  cwd?: string | null;
  deferred_fields: string[][];
}
/**
 * One live interaction request projected to a Runtime Client.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InteractionRequest".
 */
export interface InteractionRequest {
  /**
   * Identifies one process-owned native human interaction.
   *
   * Interaction identities are derived from the conversation runtime's
   * non-reused [`AttemptId`] domain plus an ordinal owned by the
   * interaction coordinator.  They are deliberately not allocated from
   * a process-local counter alone: a response retained by a client from a
   * crashed process can therefore never name a different interaction in a
   * restarted runtime.
   */
  id: string;
  /**
   * The conversation that owns the interaction.
   */
  conversation_id: string;
  /**
   * One truthful native interaction owner. Scheduled work has no model turn.
   */
  execution:
    | {
        attempt_id: AttemptId;
        turn: number;
        type: 'attempt';
      }
    | {
        run: WorkflowRunId;
        type: 'scheduled';
      };
  /**
   * The bounded interaction facts.
   */
  kind:
    | {
        review: ReviewSpecification;
        subject_digest: string;
        type: 'review';
      }
    | {
        /**
         * Caller correlation for one native invocation. Capability source is
         * independently represented by [`ToolOrigin`].
         */
        invocation_id:
          | {
              call_id: ToolCallId;
              caller: 'agent';
            }
          | {
              node: WorkflowNodeInstance;
              /**
               * Which call of the visit: 0, then one more per retry, so each call
               * is its own invocation with its own approval and events.
               */
              retry?: number;
              caller: 'workflow';
            }
          | {
              attempt_id: AttemptId;
              parent: ToolCallOccurrenceRef;
              child_sequence: number;
              caller: 'programmatic';
            };
        /**
         * Identifies a tool definition in the capability set.
         */
        tool_id: string;
        /**
         * The safe model-facing tool name.
         */
        tool_name: string;
        /**
         * The registry-resolved tool origin.
         */
        origin:
          | {
              host: {
                namespace?: string | null;
                name: string;
              };
            }
          | 'builtin'
          | {
              mcp: {
                server_id: McpServerId;
                /**
                 * Workspace origin for a workspace-authored MCP definition.
                 */
                source?: string | null;
                /**
                 * Frozen behavior hints from the selected tool declaration.
                 */
                annotations?: McpToolAnnotations | null;
                /**
                 * The Agent Plugins package that generated this registration.
                 *
                 * A plugin registration deliberately keeps three identities apart:
                 * the plugin-qualified `server_id`, the model-visible exposed name in
                 * [`ToolDefinition::name`], and the original raw server/tool names the
                 * MCP peer actually routes and authorizes. This field carries the last
                 * two, so no consumer ever has to parse an exposed alias.
                 */
                plugin?: PluginToolOrigin | null;
              };
            }
          | {
              managed_python: {
                package: string;
              };
            };
        /**
         * The resolved execution ownership of one canonical invocation.
         *
         * The runtime resolves ownership before dispatch from the tool's declared
         * policy or the native Bash background argument.
         */
        mode: 'foreground' | 'background';
        /**
         * The runtime-wide execution-permission mode.
         *
         * Modes are built into Rust and are not extensible through TOML presets.
         * Changing mode never changes Tool Registry membership, model-facing names,
         * tool Schema, MCP discovery, or capability selection.
         */
        approval_mode: 'plan' | 'automatic' | 'full_access';
        elevation_reason?: string | null;
        /**
         * Execution target's working directory, when applicable.
         */
        cwd?: string | null;
        /**
         * The already validated business arguments.  This is descriptive
         * data only; it is never accepted back as replacement input.
         */
        arguments: {
          [k: string]: unknown;
        };
        /**
         * The native policy's bounded explanation for asking.
         */
        reason: string;
        type: 'approval';
      }
    | {
        invocation_id: ToolInvocationId;
        requester: InteractionRequester1;
        questionnaire: QuestionnaireSpecification2;
        type: 'questionnaire';
      };
}
/**
 * The canonical identity of the tool that asked — a native tool, or
 * an MCP-served tool whose `ToolOrigin` names its server. Every
 * Runtime Client renders the requester from these facts and never
 * infers the source from the prompt text.
 */
export interface InteractionRequester1 {
  /**
   * Identifies a tool definition in the capability set.
   */
  tool_id: string;
  /**
   * The safe model-facing tool name.
   */
  tool_name: string;
  /**
   * The registry-resolved tool origin, which carries MCP server identity.
   */
  origin:
    | {
        host: {
          namespace?: string | null;
          name: string;
        };
      }
    | 'builtin'
    | {
        mcp: {
          server_id: McpServerId;
          /**
           * Workspace origin for a workspace-authored MCP definition.
           */
          source?: string | null;
          /**
           * Frozen behavior hints from the selected tool declaration.
           */
          annotations?: McpToolAnnotations | null;
          /**
           * The Agent Plugins package that generated this registration.
           *
           * A plugin registration deliberately keeps three identities apart:
           * the plugin-qualified `server_id`, the model-visible exposed name in
           * [`ToolDefinition::name`], and the original raw server/tool names the
           * MCP peer actually routes and authorizes. This field carries the last
           * two, so no consumer ever has to parse an exposed alias.
           */
          plugin?: PluginToolOrigin | null;
        };
      }
    | {
        managed_python: {
          package: string;
        };
      };
}
/**
 * The complete immutable facts shown to the Runtime Client.
 */
export interface QuestionnaireSpecification2 {
  /**
   * Nonempty set of related blocking questions.
   */
  questions: QuestionSpecification[];
}
/**
 * One durable child Agent, keyed by `agent_id` across every activation.
 *
 * The registry owns lifecycle arbitration. Journal ownership facts rebuild
 * identity and activation correlation; canonical child history owns content.
 * `activation_id` identifies the latest activation, while `current_activation`
 * is absent when inactive or reserving the next activation. Neither replaces
 * the stable Agent identity. Activity is bounded observation, never authority.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientAgent".
 */
export interface RuntimeClientAgent {
  once?: boolean;
  deferred_fields?: string[][];
  title: string;
  parent_agent_id: AgentId;
  /**
   * Identifies one finite activation owned by an Agent, or one finite
   * Workflow child execution.
   *
   * Repeated native Agent activations have distinct `SubagentId`s while
   * retaining the same durable `AgentId`. This is not an OS pid: process
   * identity or PID reuse can never establish durable ownership or proof
   * of physical settlement.
   */
  activation_id: string;
  /**
   * Identifies an Agent independently of its finite activations.
   * For a continuable child, this is the durable Agent-domain identity of
   * its child Conversation and remains unchanged across resume.
   */
  agent_id: string;
  /**
   * The child's own durable conversation identity.
   */
  child_conversation_id: string;
  /**
   * The canonical named-agent identity frozen at start (Issue #144).
   */
  agent: string;
  /**
   * The deterministic definition digest frozen at start (Issue #144).
   *
   * A client observing an already-running child sees the definition it
   * actually started with, so a later configuration adoption that redefines the
   * same agent name can never be mistaken for a change to that child.
   */
  definition_digest: string;
  /**
   * The deterministic **effective execution profile** digest frozen at
   * child start (Issue #258).
   *
   * It distinguishes two children of one named agent that an authorized
   * invocation override specialized differently — the same
   * `definition_digest`, different effective tools, Skills, or extensions.
   * It is committed with durable ownership, so it survives a restart
   * unchanged and a recovery-projected child reports the same value a live
   * one does.
   *
   * It is a bounded correlation identity and nothing more: no effective
   * selection, prompt, Skill body, or materialization detail is projected
   * with it, and no authority decision reads it.
   */
  profile_digest: string;
  /**
   * The authoritative lifecycle state.
   */
  state: ('admitting' | 'active' | 'stopping' | 'inactive') | 'unavailable';
  current_activation?: SubagentId | null;
  activation_state: SubagentState;
  /**
   * The bounded terminal failure/cancellation diagnostic, once known.
   *
   * A successful child's answer content never appears here (Issue
   * #178): the durable terminal inbound publication is the one result
   * channel.
   */
  detail?: string | null;
  observation: SubagentObservation;
  /**
   * The redacted execution profile frozen at child start (Issue #178);
   * `None` for recovery-projected records. Named `execution_profile`
   * on the wire: the bare `profile` key was the obsolete pre-#144
   * profile-name field and stays retired.
   */
  execution_profile?: SubagentExecutionProfile | null;
  /**
   * When the ownership committed; clients derive elapsed time from it.
   */
  started_at: string;
  /**
   * The Session execution binding this Agent froze at creation.
   */
  workspace: string;
}
/**
 * The latest live activity projection reported by the child (Issue
 * #178). Latest-value coalesced; never a lifecycle authority.
 */
export interface SubagentObservation {
  /**
   * The child-owned projection revision; strictly increasing per applied
   * transition.
   */
  revision: string;
  /**
   * Exact child-owned current Attempt; absent before start and after settlement.
   */
  attempt_id?: AttemptId | null;
  /**
   * What the child is observably doing right now.
   */
  activity:
    | {
        type: 'awaiting_activity';
      }
    | {
        /**
         * Identifies one actual provider-neutral model request.
         *
         * A request identity is distinct from an attempt, turn, retry ordinal,
         * and Event Journal sequence. Primary requests derive the `request:`
         * namespace from immutable [`RequestIdentity`](crate::model::snapshot::RequestIdentity).
         * Auxiliary requests allocate the separate `req_` `UUIDv7` namespace with
         * [`RequestId::generate_auxiliary`]. Each physical retry is a distinct
         * request. Identity alone grants no execution permission.
         */
        request_id: string;
        /**
         * The retry ordinal of THIS request: 0 for a first attempt, `n`
         * for the request the nth scheduled retry armed.
         */
        retry: number;
        type: 'model';
      }
    | {
        /**
         * The scheduled retry ordinal.
         */
        retry: number;
        type: 'retrying_model';
      }
    | {
        active: number;
        representative?: SubagentToolRepresentative | null;
        type: 'tool_group';
      }
    | {
        type: 'compacting';
      }
    | {
        /**
         * What the child waits on.
         */
        on:
          | {
              type: 'review';
            }
          | {
              /**
               * The tool awaiting approval.
               */
              tool_id?: ToolId | null;
              type: 'approval';
            }
          | {
              type: 'questionnaire';
            };
        type: 'waiting';
      };
  /**
   * When the latest applied transition was folded (child-side clock).
   */
  last_activity_at?: string | null;
  counters: SubagentActivityCounters;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SubagentToolRepresentative".
 */
export interface SubagentToolRepresentative {
  tool_call_id: ToolCallId;
  tool_id: ToolId;
  progress?: ToolProgress | null;
}
/**
 * Cumulative transition counters since the child started.
 */
export interface SubagentActivityCounters {
  /**
   * Model requests started.
   */
  model_requests: number;
  /**
   * Model retry schedules observed (cumulative count).
   */
  model_retries: number;
  /**
   * Tool executions finished (completed plus failed).
   */
  tool_executions: number;
}
/**
 * The safe, redacted execution profile of one child, frozen at child start
 * (Issue #178).
 *
 * Derived from the frozen model authority exactly once by
 * [`SubagentExecutionProfile::from_frozen`]: it carries only the effective
 * model identity and Model Profile. Credentials, endpoints, provider
 * bindings, and every other binding internal are never projected.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SubagentExecutionProfile".
 */
export interface SubagentExecutionProfile {
  /**
   * The effective fully qualified model reference (`provider/model`).
   */
  model: string;
  /**
   * The selected Model Profile, when the model declares any.
   */
  profile?: ModelProfileId | null;
}
/**
 * The structured Agent Status view of one composition.
 *
 * Derived from the exact composed status the model path consumed: the
 * structured sections and the canonical rendered representation originate
 * from the same composition, so a client never parses the rendered text
 * to recover structure and never triggers a second composition.
 *
 * The view also carries the runtime facts that place the composition in
 * conversation order: the eligible
 * [`opportunities`](Self::opportunities), each with the durable identity it
 * was established against. Placement is a runtime fact because only the
 * runtime knows it, and it is frozen where it is determined rather than
 * reconstructed downstream; how a client draws a status at that place is
 * presentation and stays entirely outside this type.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentStatusView".
 */
export interface AgentStatusView {
  /**
   * Identifies one attempt to execute an agent manifest.
   */
  attempt_id: string;
  /**
   * The turn number of the request preparation.
   */
  turn: number;
  /**
   * The canonical Agent Status User message described by this view. It is
   * the stable identity of the composition: observing the same
   * `status_message_id` twice describes one composition, never two.
   */
  status_message_id?: MessageId | null;
  source_locator?: CanonicalContentLocator | null;
  request_id?: RequestId | null;
  rendered_ref?: ContentRef | null;
  opportunities: AgentStatusOpportunityView;
  /**
   * The ordered structured sections.
   */
  sections: RuntimeClientStatusSection[];
  /**
   * The canonical rendered representation, derived from the same
   * composition as the sections.
   *
   * It exists for diagnostics and for proving that a client and the model
   * saw one composition. It is **not** a presentation source: a client
   * renders [`sections`](Self::sections) and never parses this text back
   * into structure.
   */
  rendered: string;
}
/**
 * The delivery opportunities that made this generation eligible, each
 * carrying its own placement fact.
 *
 * The Agent Status Context message is request-scoped model history: it
 * carries no transcript cursor of its own and never becomes a transcript
 * item, so placement has to be published or it cannot be known. Each
 * opportunity publishes the identity it was established against —
 * `FreshInbound` the exact inbound message, `PostToolBatch` the durable
 * position of its settled tool batch — and both were frozen by the
 * semantic owner at that establishment, not sampled when this
 * observation was folded.
 */
export interface AgentStatusOpportunityView {
  /**
   * The `FreshInbound` opportunity that produced this status, when one is
   * present. Future delivery opportunities can be added alongside it
   * without making this member structurally mandatory.
   */
  fresh_inbound?: FreshInboundOpportunityView | null;
  /**
   * The complete settled tool batch that made this existing primary step
   * eligible, when present.
   */
  post_tool_batch?: PostToolBatchOpportunityView | null;
}
/**
 * The external view of one `FreshInbound` status opportunity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "FreshInboundOpportunityView".
 */
export interface FreshInboundOpportunityView {
  /**
   * The inbound message that made status generation eligible.
   */
  target_message_id?: MessageId | null;
  target_locator?: CanonicalContentLocator | null;
  transcript_anchor?: RuntimeClientTranscriptCursor | null;
  target_metadata_ref?: ContentRef | null;
}
/**
 * The external view of one `PostToolBatch` status opportunity.
 *
 * The opportunity itself remains a marker with no durable or scheduling
 * metadata. What it carries here is the one ordering fact that places a
 * composition made from it: the durable transcript position of the canonical
 * `ToolResult` batch that established it, frozen by the Agent Loop at that
 * batch's commit.
 *
 * The freeze point matters and is the whole reason this is a published fact
 * rather than something a client or the projection reconstructs. A status is
 * composed at the primary-step preparation that consumes this opportunity,
 * but it is not observed until the durable model-turn-start commit lands,
 * and inbound acceptance is an independent durable boundary that may commit
 * in between. Anything that read "the newest durable position" at fold time
 * would place the status after an unrelated inbound turn.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PostToolBatchOpportunityView".
 */
export interface PostToolBatchOpportunityView {
  /**
   * The durable position of the settled `ToolResult` batch this
   * opportunity belongs to.
   *
   * `None` only when that batch committed no visible transcript item, in
   * which case the composition carries no transcript-position placement
   * and a client draws no annotation for it.
   */
  transcript_anchor?: RuntimeClientTranscriptCursor | null;
}
/**
 * Exactly the bounded Background presentation accepted by the Status owner.
 * Job invocation bodies and terminal results remain in the native Job read domain.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientStatusBackgroundExecution".
 */
export interface RuntimeClientStatusBackgroundExecution {
  job_id: ToolExecutionId;
  tool_name: string;
  state: BackgroundLifecycle;
  progress?: ToolProgress | null;
}
/**
 * Runtime-owned context-compaction diagnostics. The values describe
 * committed `RuntimeEvent::CompactionCompleted` facts by identity;
 * they are never a second Conversation Surface authority and never
 * carry summary content (the committed summary itself appears in
 * `messages`, like every other canonical Ledger fact).
 */
export interface RuntimeClientContextView {
  /**
   * Independent current historical projection, including inherited activations.
   */
  projection_head?: RuntimeClientProjectionHeadView | null;
  /**
   * Latest manual operation admitted in this runtime incarnation. Never inferred
   * from a newer canonical checkpoint. Absence is insufficient evidence.
   */
  manual_compaction?: RuntimeClientManualCompaction | null;
  /**
   * Latest pre-commit diagnostic; cleared when the next compaction starts.
   */
  compaction_error?: string | null;
  /**
   * Latest native measured request or committed compacted-context estimate.
   */
  occupancy?: RuntimeClientContextOccupancy | null;
  /**
   * At most two most recently admitted asynchronous compaction operations.
   */
  compaction_operations?: RuntimeClientCompactionOperation[];
  /**
   * Latest accepted fragment, scoped to the currently active operation.
   */
  compaction_progress?: RuntimeClientCompactionProgress | null;
  /**
   * Whether the runtime currently owns a context-compaction operation.
   * This is live operation state, not inferred from token usage.
   */
  compaction_in_progress: boolean;
  /**
   * Runtime Client projection statistic: the number of committed
   * compaction completions folded into this read model. The compaction
   * generation remains the conversation-owned identity.
   */
  compaction_count: number;
  /**
   * The latest committed compaction metadata, when compaction occurred.
   */
  latest_compaction?: RuntimeClientCompactionView | null;
}
/**
 * Bounded read evidence for the most recently admitted manual compaction.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientManualCompaction".
 */
export interface RuntimeClientManualCompaction {
  /**
   * Caller correlation; absent for an uncorrelated native caller.
   */
  request_id?: ManualCompactionRequestId | null;
  /**
   * False until coordinator state is restored and maintenance released.
   */
  released: boolean;
  /**
   * A confirmed native no-op, distinct from a committed checkpoint.
   */
  skipped: boolean;
  /**
   * Native cancellation released this command without a checkpoint.
   */
  cancelled: boolean;
  /**
   * Exact pre-commit failure diagnostic, if released unsuccessfully.
   */
  error?: string | null;
}
/**
 * A bounded operation observation and whether this process still owns the work.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientCompactionOperation".
 */
export interface RuntimeClientCompactionOperation {
  status: CompactionOperationStatus;
  live: boolean;
}
/**
 * Native accepted work for the currently active Compaction operation.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientCompactionProgress".
 */
export interface RuntimeClientCompactionProgress {
  operation_id: CompactionOperationId;
  /**
   * The native trigger fixed at operation admission.
   */
  mode: ('blocking' | 'manual' | 'proactive') | 'overflow';
  accepted_fragments: number;
  /**
   * Exact coverage of the latest accepted fragment, owned by its generation.
   */
  source_manifest?: AuxiliarySourceManifest | null;
  generation?: SummaryGenerationRef | null;
}
/**
 * The enclosing Summary Call owns the ordered pages. The endpoints also
 * identify the exact number of consecutive projection occurrences.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliarySourceManifest".
 */
export interface AuxiliarySourceManifest {
  first: AuxiliarySourceRange;
  last: AuxiliarySourceRange;
  digest: AuxiliaryFingerprint;
}
/**
 * A half-open byte range in the deterministic rendered text of one selected
 * projection occurrence, rather than an offset in canonical JSON. Empty
 * rendered occurrences use `[0, 0)` and still identify their coverage.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliarySourceRange".
 */
export interface AuxiliarySourceRange {
  projection_index: number;
  role: AuxiliarySourceRole;
  byte_start: number;
  byte_end: number;
}
/**
 * Exact auxiliary Summary Call that generated one retained checkpoint.
 *
 * This is source execution provenance, not an input-identity inference. The
 * source Conversation and original inclusive Journal cut remain stable across
 * repeated Clone/Fork operations.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SummaryGenerationRef".
 */
export interface SummaryGenerationRef {
  conversation_id: ConversationId;
  call_id: AuxiliaryCallId;
  through_journal: string;
}
/**
 * The active capability projection.
 */
export interface CapabilityView {
  /**
   * Tools selected for this capability generation, in registry order.
   */
  configured_tools: RuntimeClientTool[];
  /**
   * The active monotonic capability revision.
   */
  revision: string;
  /**
   * The active Tool catalog in registry order.
   */
  tools?: RuntimeClientTool[];
  /**
   * The complete available Tool catalog, including inactive Tools. The
   * active set above is an explicit subset; availability never implies
   * model activation.
   */
  available_tools?: RuntimeClientTool[];
  /**
   * The deterministic model-visible Skill catalog ordered by Skill name.
   * Skills hidden by `disable-model-invocation` remain runtime-owned but
   * are omitted here. Every entry includes the canonical absolute host
   * path of its `SKILL.md`.
   */
  skills?: RuntimeClientSkill[];
  /**
   * The typed availability of every evaluated optional capability
   * source, in deterministic source-identity order (Issue #81).
   */
  sources?: CapabilitySourceView[];
}
/**
 * One external tool catalog entry.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientTool".
 */
export interface RuntimeClientTool {
  /**
   * Identifies a tool definition in the capability set.
   */
  id: string;
  /**
   * The stable model-facing tool name.
   */
  name: string;
  /**
   * The human-readable description.
   */
  description: string;
  /**
   * The canonical JSON Schema of accepted arguments.
   */
  input_schema: {
    [k: string]: unknown;
  };
  /**
   * Programmatic result contract, omitted when the source declares none.
   */
  output_schema?: {
    [k: string]: unknown;
  };
  /**
   * Who owns an invocation: attempt (foreground) or conversation
   * (background).
   */
  execution_policy: 'foreground_only' | 'background_only';
  /**
   * The replay policy.
   */
  replay_policy: 'never' | 'idempotent';
  /**
   * Where the tool comes from.
   */
  origin:
    | {
        host: {
          namespace?: string | null;
          name: string;
        };
      }
    | 'builtin'
    | {
        mcp: {
          server_id: McpServerId;
          /**
           * Workspace origin for a workspace-authored MCP definition.
           */
          source?: string | null;
          /**
           * Frozen behavior hints from the selected tool declaration.
           */
          annotations?: McpToolAnnotations | null;
          /**
           * The Agent Plugins package that generated this registration.
           *
           * A plugin registration deliberately keeps three identities apart:
           * the plugin-qualified `server_id`, the model-visible exposed name in
           * [`ToolDefinition::name`], and the original raw server/tool names the
           * MCP peer actually routes and authorizes. This field carries the last
           * two, so no consumer ever has to parse an exposed alias.
           */
          plugin?: PluginToolOrigin | null;
        };
      }
    | {
        managed_python: {
          package: string;
        };
      };
}
/**
 * One external Skill catalog entry.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientSkill".
 */
export interface RuntimeClientSkill {
  /**
   * The validated standard Skill identity.
   */
  id: string;
  /**
   * The immutable Skill version identity.
   */
  version_id: string;
  /**
   * The validated standard Skill name.
   */
  name: string;
  /**
   * The validated standard Skill description.
   */
  description: string;
  /**
   * The canonical absolute host path of the package's `SKILL.md`.
   *
   * This is a real filesystem path, not a runtime-owned virtual locator:
   * a Skill package is an ordinary host directory, and the same path
   * serves Read, Bash, Grep, and Find alike.
   */
  location: string;
}
/**
 * One optional capability source's availability projection.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CapabilitySourceView".
 */
export interface CapabilitySourceView {
  /**
   * The stable source identity.
   */
  source:
    | {
        package: string;
        type: 'managed_python';
      }
    | {
        /**
         * Identifies an MCP server bound to the runtime.
         */
        server_id: string;
        type: 'mcp';
      };
  /**
   * The authoritative availability state.
   */
  state:
    | {
        type: 'unprepared';
      }
    | {
        type: 'ready';
      }
    | {
        type: 'unavailable';
      };
}
/**
 * The active runtime resource generation: the project context files
 * the runtime actually loaded, and whether an agent profile is frozen
 * into the generation.
 *
 * This is deliberately separate from [`CapabilityView`]: a
 * resource publication advances the resource revision while the
 * capability revision stays put. Nothing here is conversation content
 * — a project context file is request input the runtime assembles into
 * the Effective System Prompt, never a canonical Ledger message.
 */
export interface RuntimeClientResourcesView {
  /**
   * Facts copied from the same immutable generation as this revision.
   * Deferred inspection facts are loaded through finite native field pages.
   */
  inspection?: CapabilityInspection | null;
  /**
   * Identifies one immutable process-local runtime resource generation.
   *
   * This is deliberately separate from `ContextGeneration` (one context
   * assembly provenance set) and `CapabilityRevision` (one executable
   * capability set). A resource-only change may advance this revision while
   * retaining an identical capability revision.
   */
  revision?: string;
  /**
   * The runtime-loaded project instruction files, root-most to
   * workspace, in the exact order the runtime concatenated them.
   */
  context_files?: RuntimeClientContextFile[];
  /**
   * Whether an immutable agent profile/persona is frozen into this
   * generation. The persona text itself is runtime-owned request input.
   */
  agent_profile?: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CapabilityInspection".
 */
export interface CapabilityInspection {
  definitions: ResourceDefinition[];
  resource_diagnostics: ResourceDiagnostic[];
  main?: AgentInspection | null;
  agents: {
    [k: string]: AgentInspection;
  };
  workflows: {
    [k: string]: WorkflowInspection;
  };
  sources: {
    [k: string]: SourceInspection;
  };
  skills: SkillProvenance[];
  skill_diagnostics: SkillDiagnostic[];
}
/**
 * A defined identity is independent of selection and materialization. Clients
 * present these native facts without discovering paths or computing overlays.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ResourceDefinition".
 */
export interface ResourceDefinition {
  family: ResourceFamily;
  name: string;
  location: ResourceLocation;
  plugin?: PluginProvenance | null;
  valid: boolean;
}
/**
 * Frozen authored ownership of a complete resource identity. Discovery records
 * the losing location without parsing or borrowing any of its fields.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ResourceLocation".
 */
export interface ResourceLocation {
  scope: SourceScope;
  path: string;
  shadowed?: string | null;
}
/**
 * Bounded resource diagnostics expose source ownership, never source contents.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ResourceDiagnostic".
 */
export interface ResourceDiagnostic {
  subject: ResourceDiagnosticSubject;
  file?: string | null;
  /**
   * The authored field the loader located the failure at. It locates the
   * failure inside `file`; it is not an identity.
   */
  field: string;
  reason: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentInspection".
 */
export interface AgentInspection {
  terminal: TerminalPolicy;
  identity: AgentIdentity;
  source?: string | null;
  declared_direct?: string[] | null;
  tools: ToolInspection[];
  /**
   * The runtime-composed Agent control group. It is derived from the
   * admitted `agents` alone, never from `tool_selection`, and is either
   * empty or all five controls.
   */
  agent_controls: ToolInspection[];
  tool_selection: ToolSelectionDocument;
  routes: EffectiveToolRoutes;
  skills: SkillProvenance[];
  agents: SubagentName[];
  workflows: WorkflowId[];
  plugins: ExtensionInspection[];
  diagnostics: AgentProfileDiagnostic[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolInspection".
 */
export interface ToolInspection {
  id: ToolId;
  name: string;
  origin: ToolOrigin;
}
/**
 * Complete tool selection shared by Root, Named and Workflow Agents.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolSelectionDocument".
 */
export interface ToolSelectionDocument {
  mode?: CodeMode;
  native?: {
    [k: string]: SourceExposure;
  };
  sources?: {
    [k: string]: SourcePolicyDocument;
  };
}
/**
 * One authored Agent policy. A higher layer replaces this value as a unit.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourcePolicyDocument".
 */
export interface SourcePolicyDocument {
  exposure: SourceExposure;
  selection: SourceToolSelection;
  /**
   * Explicit resource access remains independent of subsequent tool edits.
   */
  resources?: boolean | null;
  /**
   * A paused source remembers its script restriction across sessions.
   */
  resume_code_mode?: boolean;
  resume_code_tools?: string[];
  tool_exposure?: {
    [k: string]: SourceExposure;
  };
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EffectiveToolRoutes".
 */
export interface EffectiveToolRoutes {
  native: {
    [k: string]: EffectiveToolRoute;
  };
  registered: {
    [k: string]: EffectiveToolRoute;
  };
  sources: {
    [k: string]: EffectiveSourceRoutes;
  };
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EffectiveToolRoute".
 */
export interface EffectiveToolRoute {
  owner: ToolOwner;
  configured?: SourceExposure | null;
  direct: RouteStatus;
  script: RouteStatus;
  origin: ExposureOrigin;
  /**
   * Absence means that the relevant binding is unknown or target-dependent.
   */
  permissions?: ResourcePermissionSet | null;
  permission_origins?: PermissionOrigins | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PermissionOrigins".
 */
export interface PermissionOrigins {
  plan: PermissionOrigin;
  automatic: PermissionOrigin;
  full_access: PermissionOrigin;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EffectiveSourceRoutes".
 */
export interface EffectiveSourceRoutes {
  exposure: SourceExposure;
  demand: SourceDemand;
  status: RouteStatus;
  script: RouteStatus;
  tools: {
    [k: string]: EffectiveToolRoute;
  };
  resources: EffectiveToolRoute;
  /**
   * Per-helper exceptions use the helper's native name, never a rendered alias.
   */
  resource_tools: {
    [k: string]: EffectiveToolRoute;
  };
  binding?: PluginProvenance | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ExtensionInspection".
 */
export interface ExtensionInspection {
  identity: NativeExtension;
  active: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowAdmissionDiagnostic".
 */
export interface WorkflowAdmissionDiagnostic {
  path: string;
  reason: WorkflowDependencyFailure;
}
/**
 * One runtime-loaded project instruction file.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientContextFile".
 */
export interface RuntimeClientContextFile {
  /**
   * The canonical absolute host path the runtime read.
   */
  path: string;
  /**
   * The exact byte length of the loaded content.
   */
  bytes: number;
}
/**
 * The redacted client-facing projection of the session model state.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionModelView".
 */
export interface SessionModelView {
  configured: SessionModelConfig1;
  /**
   * The effective primary invocation last resolved for `configured`.
   * Absent only when the Session was loaded with an already unavailable
   * selection.
   */
  effective?: ModelInvocationView3 | null;
  /**
   * The shared auxiliary policy last resolved for `configured`, absent
   * exactly when `effective` is.
   */
  auxiliary?: AuxiliaryModelView | null;
  /**
   * Why the Session's published Model Catalog does not admit
   * `configured`. While present, `effective` and `auxiliary` are display
   * facts only: no new Attempt is admitted until a valid selection is
   * committed, and nothing falls back to a default.
   */
  unavailable?: string | null;
}
/**
 * The authoritative mutable model configuration of one conversation
 * session.
 *
 * This one type is the session's state, the `model_get` result, and the
 * `model_set` parameter: an update is a whole-state replacement, never an
 * ambiguous JSON patch.
 */
export interface SessionModelConfig1 {
  /**
   * The selected catalog model.
   */
  model: string;
  /**
   * The selected Model Profile; the model's `default_profile` is used
   * when absent.
   */
  profile?: ModelProfileId | null;
  /**
   * The session request-parameter overrides.
   */
  requestParams?: {
    [k: string]: unknown;
  };
  /**
   * The session output-budget override; the selected profile's default,
   * else the model's hard maximum, is used when absent.
   */
  maxOutputTokens?: number | null;
  /**
   * Shared Auxiliary Model policy for every Auxiliary consumer.
   */
  auxiliary?:
    | {
        /**
         * Profile strategy for the Session primary model.
         */
        profile?:
          | {
              mode: 'lowest';
            }
          | {
              mode: 'model_default';
            }
          | {
              /**
               * The identity of one Model Profile declared by a model.
               *
               * The runtime assigns no meaning to the name: `fast`, `precise`, `creative`,
               * `thinking-32k`, and `deep` are all just names whose behaviour is exactly
               * the profile's output default and
               * `request_params`.
               */
              id: string;
              mode: 'explicit';
            };
        /**
         * Auxiliary request-parameter overrides; never inherit Session overrides.
         */
        request_params?: {
          [k: string]: unknown;
        };
        /**
         * Auxiliary output-budget override.
         */
        max_output_tokens?: number | null;
        mode: 'session';
      }
    | {
        /**
         * The catalog model reference.
         */
        model: string;
        /**
         * Profile strategy for that model.
         */
        profile?:
          | {
              mode: 'lowest';
            }
          | {
              mode: 'model_default';
            }
          | {
              /**
               * The identity of one Model Profile declared by a model.
               *
               * The runtime assigns no meaning to the name: `fast`, `precise`, `creative`,
               * `thinking-32k`, and `deep` are all just names whose behaviour is exactly
               * the profile's output default and
               * `request_params`.
               */
              id: string;
              mode: 'explicit';
            };
        /**
         * Explicit auxiliary request-parameter overrides.
         */
        request_params?: {
          [k: string]: unknown;
        };
        /**
         * Explicit auxiliary output-budget override.
         */
        max_output_tokens?: number | null;
        mode: 'explicit';
      };
}
/**
 * The redacted client-facing projection of one resolved model invocation.
 *
 * It carries no credential, no adapter object, no provider HTTP client, and
 * no synchronization identity. The effective request parameters *are*
 * exposed: they are provider-owned configuration a model-control client
 * needs, and they can never contain credential material because a
 * credential is never a request parameter.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelInvocationView".
 */
export interface ModelInvocationView3 {
  /**
   * A fully qualified `provider/model` catalog reference.
   */
  model: string;
  /**
   * The model interaction protocol an adapter must speak.
   */
  protocol: 'openai_chat_completions' | 'openai_responses' | 'anthropic_messages';
  /**
   * The model's context window in tokens.
   */
  contextWindow: number;
  /**
   * The model's configured maximum output tokens.
   */
  modelMaxOutputTokens: number;
  /**
   * The effective output budget.
   */
  maxOutputTokens: number;
  /**
   * The selected Model Profile, when the model declares any.
   */
  profile?: ModelProfileId | null;
  /**
   * The effective opaque provider request parameters.
   */
  requestParams?: {
    [k: string]: unknown;
  };
  capabilities: ModelCapabilities;
  declaredCapabilities: ModelCapabilities1;
}
/**
 * Derived availability of the existing native Session model authority.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientModelStatus".
 */
export interface RuntimeClientModelStatus {
  available: boolean;
  body_deferred: boolean;
  /**
   * Existing native Session binding revision; absent for an unbound read source.
   */
  binding_revision?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientGoalView".
 */
export interface RuntimeClientGoalView {
  current?: RuntimeClientGoalSnapshot | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientGoalSnapshot".
 */
export interface RuntimeClientGoalSnapshot {
  reference: GoalRef;
  objective: string;
  objective_deferred: boolean;
  phase: GoalPhase;
  activation: GoalActivation;
  blocked_reason?: string | null;
  blocked_reason_deferred: boolean;
  autonomous_round_budget: number;
  autonomous_rounds_consumed: number;
  origin: RuntimeClientGoalOrigin;
  last_round_message_id?: MessageId | null;
  last_round_message_id_deferred: boolean;
  fields: RuntimeClientGoalFieldRef[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientGoalFieldRef".
 */
export interface RuntimeClientGoalFieldRef {
  reference: GoalRef;
  /**
   * Path in the existing indexed native `GoalView` value, not a credential.
   */
  path: string[];
}
/**
 * One Runtime Client event pushed on the observation stream.
 *
 * The envelope carries the cursor the event was published at, so a client
 * resuming after a cursor always knows the exact stream position of every
 * observation. Notifications structurally carry no request id.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientProtocolEvent".
 */
export interface RuntimeClientProtocolEvent {
  /**
   * The external cursor of the Runtime Client observation stream.
   *
   * A cursor identifies one position in the externally visible
   * `RuntimeClientEvent` sequence: cursor `C` means "every Runtime Client
   * event through event `C` has been applied to the snapshot". It is:
   *
   * - monotonic within the Runtime Client observation stream;
   * - **not** an alias of `u64`;
   * - **not** the mailbox [`InboundSequence`];
   * - **not** [`RuntimeEventEnvelope::sequence`](crate::events::types::RuntimeEventEnvelope);
   * - **not** any future Event Journal sequence;
   * - owned by the runtime observation stream, so it survives attachment
   *   detach/reconnect;
   * - independent of its numeric representation: protocol versioning never
   *   derives anything from cursor encoding.
   *
   * Cursor allocation is committed by exactly one linearization owner (the
   * Runtime Client projection) together with event publication; overflow
   * fails explicitly and never wraps.
   */
  cursor: string;
  /**
   * The typed external event payload.
   */
  event:
    | {
        events: RuntimeClientEvent[];
        metadata: ProjectionMetadata;
        type: 'projection_transition';
      }
    | {
        events: RuntimeClientEvent[];
        metadata: MetadataDelta;
        type: 'projection_delta';
      }
    | {
        projection_head?: RuntimeClientProjectionHeadView | null;
        transcript: TranscriptDelta;
        trace?: TracePage | null;
        occupancy?: RuntimeClientContextOccupancy | null;
        todos?: TodoSnapshot | null;
        type: 'read_domains_patched';
      }
    | {
        attempt_id?: AttemptId | null;
        descriptor: RuntimeClientMessageDescriptor;
        head: ListDelta6;
        transcript_cursor?: RuntimeClientTranscriptCursor | null;
        evicted_message_id?: MessageId | null;
        type: 'message_descriptor_patched';
      }
    | {
        transition: string;
        checkpoint: CheckpointDelta;
        type: 'checkpoint_patched';
      }
    | {
        transition: string;
        checkpoint: RuntimeClientCheckpoint;
        type: 'checkpoint_advanced';
      }
    | {
        position: number;
        attempt_id: AttemptId;
        message_id: MessageId;
        block_index: ContentBlockIndex;
        kind: string;
        base_length: string;
        end_length: string;
        content_revision: string;
        inline_delta?: string | null;
        content_ref: ContentRef;
        type: 'block_content_advanced';
      }
    | {
        projection_head?: RuntimeClientProjectionHeadView | null;
        transcript: RuntimeClientTranscriptPage;
        /**
         * A supplied native Trace head replaces the loaded cache. None leaves
         * its issued cut/pins intact; native facts advertise independent Trace reads.
         */
        trace?: TracePage | null;
        occupancy?: RuntimeClientContextOccupancy | null;
        todos?: TodoSnapshot | null;
        type: 'read_domains_updated';
      }
    | {
        type: 'trace_changed';
      }
    | {
        view: RuntimeClientGoalView;
        type: 'goal_changed';
      }
    | {
        workflows: WorkflowSnapshot1;
        type: 'workflows_updated';
      }
    | {
        /**
         * Identifies one attempt to execute an agent manifest.
         */
        attempt_id: string;
        /**
         * The immutable model snapshot the attempt froze at admission.
         */
        model?: AttemptModelView | null;
        /**
         * Native frozen admission evidence, absent when unavailable.
         */
        execution_settings?: AdmittedSettings | null;
        type: 'attempt_started';
      }
    | {
        /**
         * Identifies one attempt to execute an agent manifest.
         */
        attempt_id: string;
        /**
         * The platform-level settlement.
         */
        outcome:
          | {
              /**
               * The normalized finish reason.
               */
              finish_reason:
                | {
                    type: 'stop';
                  }
                | {
                    type: 'tool_calls';
                  }
                | {
                    type: 'length';
                  }
                | {
                    type: 'content_filter';
                  }
                | {
                    type: 'refusal';
                  }
                | {
                    /**
                     * The original provider reason, preserved for diagnostics.
                     */
                    reason: string;
                    type: 'other';
                  };
              /**
               * The original reason exceeds its finite inline preview.
               */
              finish_reason_deferred?: boolean;
              /**
               * Exact allowlisted reason bytes at the published native cut.
               */
              finish_reason_source?: JournalFieldRef | null;
              type: 'completed';
            }
          | {
              /**
               * Why an operation was cancelled.
               */
              reason:
                | 'user_requested'
                | 'runtime_shutdown'
                | 'parent_cancelled'
                | 'subagent_execution_deadline_exceeded';
              type: 'cancelled';
            }
          | {
              type: 'timed_out';
            }
          | {
              /**
               * Which limit was exceeded.
               */
              limit: 'max_turns' | 'max_tool_calls' | 'max_runtime_seconds';
              type: 'limit_exceeded';
            }
          | {
              /**
               * The normalized client-visible failure of one attempt.
               *
               * This is the external projection of the internal [`AttemptFailure`](rustx_types::events::types::AttemptFailure): provider-specific fields
               * (such as the raw provider error code) never appear here.
               */
              error:
                | {
                    /**
                     * Error classes the runtime distinguishes for retry/termination decisions.
                     * Provider SDK error structs never cross this boundary.
                     */
                    kind:
                      | 'invalid_request'
                      | 'authentication'
                      | 'rate_limit'
                      | 'timeout'
                      | 'transport'
                      | 'provider_error'
                      | 'context_window_exceeded'
                      | 'cancelled'
                      | 'unsupported'
                      | 'native_format_unsupported'
                      | 'structured_output_contract_violation'
                      | 'malformed_tool_proposal'
                      | 'generation_degenerated'
                      | 'generation_budget_exceeded';
                    /**
                     * The normalized human-readable message.
                     */
                    message: string;
                    /**
                     * The retry hint, when the provider reported one.
                     */
                    retry_after_ms?: string | null;
                    type: 'model';
                  }
                | {
                    /**
                     * The normalized runtime error.
                     */
                    error:
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'internal';
                        }
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'invalid_state';
                        }
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'unsupported';
                        }
                      | {
                          type: 'missing_workflow_output';
                        }
                      | {
                          /**
                           * The consecutive malformed tool batches that ended the attempt.
                           */
                          batches: number;
                          type: 'malformed_tool_call_limit';
                        }
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'durable_store';
                        }
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'contract_violation';
                        }
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'context_preparation_failed';
                        }
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'context_compaction_failed';
                        }
                      | {
                          /**
                           * The policy's bounded rejection reason.
                           */
                          reason: string;
                          type: 'pre_step_rejected';
                        }
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'pre_step_policy_failed';
                        }
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'tool_result_observation_failed';
                        }
                      | {
                          /**
                           * The bounded recovery diagnostic: which durable evidence settled
                           * the attempt and what remained indeterminate.
                           */
                          message: string;
                          type: 'restart_interrupted';
                        }
                      | {
                          /**
                           * Human-readable diagnostic message.
                           */
                          message: string;
                          type: 'deferred_context_rejected';
                        };
                    type: 'runtime';
                  };
              /**
               * The normalized diagnostic exceeds its finite inline preview.
               */
              error_deferred?: boolean;
              /**
               * Normalized diagnostic source; never a raw provider error.
               */
              error_source?: JournalFieldRef | null;
              type: 'failed';
            };
        type: 'attempt_settled';
      }
    | {
        /**
         * Identifies one attempt to execute an agent manifest.
         */
        attempt_id: string;
        /**
         * The exact folded number of completed turns.
         */
        turn: number;
        type: 'attempt_turn_updated';
      }
    | {
        /**
         * Identifies one attempt to execute an agent manifest.
         */
        attempt_id: string;
        usage: ModelUsage1;
        type: 'attempt_usage_updated';
      }
    | {
        owner: string;
        cut: ObservationCollectionCut;
        head: RuntimeClientInteractionHeader[];
        type: 'pending_head_changed';
      }
    | {
        interaction: RuntimeClientInteractionHeader1;
        type: 'interaction_pending';
      }
    | {
        interaction: InteractionRef1;
        /**
         * The exact terminal rendezvous outcome.
         */
        outcome:
          | {
              kind: ToolDeadlineKind;
              type: 'deadline_expired';
            }
          | {
              /**
               * The accepted response.
               */
              response:
                | {
                    response: ReviewResponse;
                    type: 'review';
                  }
                | {
                    /**
                     * The finite approval decision.  It has no tool arguments.
                     */
                    decision:
                      | {
                          type: 'allow';
                        }
                      | {
                          /**
                           * A bounded client-facing reason.
                           */
                          reason: string;
                          type: 'deny';
                        };
                    type: 'approval';
                  }
                | {
                    /**
                     * A submitted answer set or explicit decline.
                     */
                    response:
                      | {
                          type: 'submitted';
                          value: QuestionnaireSubmission2;
                        }
                      | {
                          type: 'declined';
                        };
                    type: 'questionnaire';
                  };
              type: 'responded';
            }
          | {
              /**
               * Why an operation was cancelled.
               */
              reason:
                | 'user_requested'
                | 'runtime_shutdown'
                | 'parent_cancelled'
                | 'subagent_execution_deadline_exceeded';
              type: 'cancelled';
            };
        type: 'interaction_settled';
      }
    | {
        interaction: InteractionRef2;
        type: 'interaction_removed';
      }
    | {
        audit: RuntimeClientTranscriptInteractionRequested;
        /**
         * The cursor domain of durable transcript paging.
         */
        transcript_cursor: string;
        type: 'interaction_audit_requested';
      }
    | {
        audit: RuntimeClientTranscriptInteractionSettled;
        /**
         * The cursor domain of durable transcript paging.
         */
        transcript_cursor: string;
        type: 'interaction_audit_settled';
      }
    | {
        item: RuntimeClientTranscriptConfigurationApplied;
        /**
         * The cursor domain of durable transcript paging.
         */
        transcript_cursor: string;
        type: 'configuration_applied';
      }
    | {
        context: RuntimeClientContextView1;
        type: 'context_compaction_operation_updated';
      }
    | {
        context: RuntimeClientContextView2;
        /**
         * The owning attempt for automatic compaction; absent for manual
         * idle maintenance.
         */
        attempt_id?: AttemptId | null;
        type: 'context_compaction_started';
      }
    | {
        context: RuntimeClientContextView1;
        attempt_id?: AttemptId | null;
        type: 'context_compaction_progressed';
      }
    | {
        context: RuntimeClientContextView1;
        attempt_id?: AttemptId | null;
        type: 'context_compaction_cancelled';
      }
    | {
        context: RuntimeClientContextView1;
        attempt_id?: AttemptId | null;
        type: 'context_compaction_skipped';
      }
    | {
        context: RuntimeClientContextView3;
        /**
         * The owning attempt for automatic compaction; absent for manual
         * idle maintenance.
         */
        attempt_id?: AttemptId | null;
        /**
         * The runtime-owned failure diagnostic.
         */
        error: string;
        type: 'context_compaction_failed';
      }
    | {
        /**
         * The owning attempt for automatic compaction; absent for manual
         * idle maintenance.
         */
        attempt_id?: AttemptId | null;
        context: RuntimeClientContextView4;
        type: 'context_compacted';
      }
    | {
        /**
         * Identifies one actual provider-neutral model request.
         *
         * A request identity is distinct from an attempt, turn, retry ordinal,
         * and Event Journal sequence. Primary requests derive the `request:`
         * namespace from immutable [`RequestIdentity`](crate::model::snapshot::RequestIdentity).
         * Auxiliary requests allocate the separate `req_` `UUIDv7` namespace with
         * [`RequestId::generate_auxiliary`]. Each physical retry is a distinct
         * request. Identity alone grants no execution permission.
         */
        request_id: string;
        /**
         * Identifies one attempt to execute an agent manifest.
         */
        attempt_id: string;
        /**
         * Identifies a committed canonical message block.
         */
        message_id: string;
        type: 'assistant_message_started';
      }
    | {
        position: number;
        foreground_position: number;
        /**
         * Identifies one attempt to execute an agent manifest.
         */
        attempt_id: string;
        /**
         * Identifies a committed canonical message block.
         */
        message_id: string;
        /**
         * A stable index identifying one content block within the ordered content
         * list of the canonical message being assembled.
         *
         * Streaming facts (text deltas, reasoning deltas, provider continuation
         * state, tool-call content) reference the block they belong to by this
         * index, so interleaved and multiple blocks remain unambiguous without
         * exposing any provider-specific block id type.
         */
        block_index: number;
        call: RuntimeClientToolCall;
        type: 'tool_call_started';
      }
    | {
        position: number;
        foreground_position: number;
        /**
         * Exact native assembled representation; clients must not reserialize JSON numbers.
         */
        arguments_json: string;
        /**
         * Identifies one attempt to execute an agent manifest.
         */
        attempt_id: string;
        /**
         * Identifies a committed canonical message block.
         */
        message_id: string;
        /**
         * A stable index identifying one content block within the ordered content
         * list of the canonical message being assembled.
         *
         * Streaming facts (text deltas, reasoning deltas, provider continuation
         * state, tool-call content) reference the block they belong to by this
         * index, so interleaved and multiple blocks remain unambiguous without
         * exposing any provider-specific block id type.
         */
        block_index: number;
        call: RuntimeClientToolCall1;
        arguments_ref?: ContentRef | null;
        type: 'tool_call_assembled';
      }
    | {
        attempt_id: AttemptId;
        message_id: MessageId;
        request_id: RequestId;
        type: 'assistant_message_discarded';
      }
    | {
        attempt_id: AttemptId;
        previous_locator: CanonicalContentLocator;
        occurrence: RuntimeClientToolOccurrence;
        metadata_ref?: ContentRef | null;
        type: 'tool_occurrence_rebound';
      }
    | {
        attempt_id: AttemptId;
        occurrence: RuntimeClientToolOccurrence;
        result: ToolExecutionResult;
        result_deferred: boolean;
        result_metadata_ref?: ContentRef | null;
        type: 'tool_result_committed';
      }
    | {
        /**
         * Identifies one attempt to execute an agent manifest.
         */
        attempt_id: string;
        occurrence?: RuntimeClientToolOccurrence | null;
        metadata_ref?: ContentRef | null;
        /**
         * The logical tool-call identity.
         */
        tool_call_id?: ToolCallId | null;
        /**
         * The canonical tool identity.
         */
        tool_id?: ToolId | null;
        type: 'tool_execution_started';
      }
    | {
        /**
         * Identifies one attempt to execute an agent manifest.
         */
        attempt_id: string;
        occurrence?: RuntimeClientToolOccurrence | null;
        metadata_ref?: ContentRef | null;
        /**
         * The logical tool-call identity.
         */
        tool_call_id?: ToolCallId | null;
        /**
         * The canonical tool identity.
         */
        tool_id?: ToolId | null;
        /**
         * The detached runtime execution instance for background work;
         * `None` for foreground executions (no fake id is invented).
         */
        execution_id?: ToolExecutionId | null;
        progress: ToolProgress1;
        type: 'tool_execution_progress';
      }
    | {
        /**
         * Identifies one attempt to execute an agent manifest.
         */
        attempt_id: string;
        occurrence?: RuntimeClientToolOccurrence | null;
        metadata_ref?: ContentRef | null;
        /**
         * The logical tool-call identity.
         */
        tool_call_id?: ToolCallId | null;
        /**
         * The canonical tool identity.
         */
        tool_id?: ToolId | null;
        result: ToolExecutionResult3;
        result_source?: JournalFieldRef | null;
        result_metadata_ref?: ContentRef | null;
        type: 'tool_execution_settled';
      }
    | {
        attempt_id?: AttemptId | null;
        descriptor: RuntimeClientMessageDescriptor;
        head: RuntimeClientMessageDescriptor[];
        transcript_cursor?: RuntimeClientTranscriptCursor | null;
        evicted_message_id?: MessageId | null;
        type: 'message_descriptor_committed';
      }
    | {
        /**
         * Exact display-head eviction; canonical history remains authoritative and readable.
         */
        evicted_message_id?: MessageId | null;
        /**
         * The committing attempt, when one is active.
         */
        attempt_id?: AttemptId | null;
        /**
         * The canonical conversation message.
         *
         * The `role` discriminator is stable: `user`, `assistant`, `tool`.
         * No additional top-level role exists.
         */
        message:
          | (UserMessageBlock & {
              role: 'user';
            })
          | (AssistantMessageBlock & {
              role: 'assistant';
            })
          | (ToolMessageBlock & {
              role: 'tool';
            });
        /**
         * The durable transcript position, absent for hidden Context facts.
         */
        transcript_cursor?: RuntimeClientTranscriptCursor | null;
        type: 'message_committed';
      }
    | {
        /**
         * Identifies one attempt to execute an agent manifest.
         */
        attempt_id: string;
        /**
         * The turn number of the request preparation.
         */
        turn: number;
        status: AgentStatusView1;
        /**
         * The composition this admission pushed out of the bounded window,
         * when the window was already full.
         *
         * `None` when nothing left the window — including for a replayed
         * observation of a composition the window already holds, which
         * admits nothing and therefore evicts nothing. A client removes
         * exactly this identity before applying the identity-keyed
         * admission, so replay stays idempotent and can never displace an
         * unrelated composition.
         */
        evicted_status_message_id?: MessageId | null;
        evicted_status_locator?: CanonicalContentLocator | null;
        type: 'agent_status_composed';
      }
    | {
        /**
         * Complete committed pending projection, in durable sequence order.
         */
        pending: InboundItemView[];
        /**
         * Bounded Followup head in native admission order.
         */
        followups?: InboundItemView[];
        /**
         * Total pending Followups, including those outside the head.
         */
        followup_total?: string;
        type: 'pending_inbound_changed';
      }
    | {
        /**
         * A conversation-scoped inbound sequence number.
         *
         * The sequence identifies one item of the conversation's inbound ordering
         * domain. It is **not**
         * [`RuntimeEventEnvelope`](rustx_types::events::types::RuntimeEventEnvelope)`::sequence`
         * and is never allocated from the Event Journal sequence; the durable
         * Pending Inbound Inbox owns allocation, and the first successful
         * acceptance of a conversation receives `1`.
         */
        sequence: string;
        message: UserMessageBlock2;
        /**
         * Pending messages have no transcript position.
         */
        transcript_cursor?: RuntimeClientTranscriptCursor | null;
        type: 'inbound_enqueued';
      }
    | {
        /**
         * A conversation-scoped inbound sequence number.
         *
         * The sequence identifies one item of the conversation's inbound ordering
         * domain. It is **not**
         * [`RuntimeEventEnvelope`](rustx_types::events::types::RuntimeEventEnvelope)`::sequence`
         * and is never allocated from the Event Journal sequence; the durable
         * Pending Inbound Inbox owns allocation, and the first successful
         * acceptance of a conversation receives `1`.
         */
        watermark: string;
        /**
         * The number of drained items.
         */
        count: number;
        /**
         * The drained message identities in inbound sequence order.
         */
        message_ids: MessageId[];
        type: 'inbound_drained';
      }
    | {
        domain: string;
        cut: ObservationCollectionCut;
        type: 'collection_changed';
      }
    | {
        position: number;
        evicted_job_id?: ToolExecutionId | null;
        job: RuntimeClientJob1;
        type: 'job_updated';
      }
    | {
        position: number;
        evicted_agent_id?: AgentId | null;
        agent: RuntimeClientAgent1;
        type: 'agent_updated';
      }
    | {
        capabilities: CapabilityView2;
        type: 'capability_updated';
      }
    | {
        plugins?: EffectivePlugins | null;
        model?: SessionModelView | null;
        model_status: RuntimeClientModelStatus;
        approval_mode: ExecutionPermissionMode;
        capabilities: CapabilityView3;
        resources: RuntimeClientResourcesView2;
        type: 'resource_generation_updated';
      }
    | {
        /**
         * The redacted session model state after the update.
         */
        model?: SessionModelView | null;
        model_status: RuntimeClientModelStatus;
        type: 'session_model_changed';
      }
    | {
        type: 'runtime_shutdown';
      }
    | {
        /**
         * The operation that failed persistently.
         */
        operation: string;
        /**
         * The human-readable failure diagnostic.
         */
        diagnostic: string;
        type: 'runtime_durability_failed';
      };
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "MetadataDelta".
 */
export interface MetadataDelta {
  base_cursor: RuntimeClientCursor;
  read_cut: ReadCutDelta;
  content?: ListDelta | null;
  collections?: ListDelta2 | null;
}
/**
 * Scope remains explicit on each record. Every other unchanged cut component
 * is inherited only from the cursor-checked baseline in that same scope.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ReadCutDelta".
 */
export interface ReadCutDelta {
  conversation_id: ConversationId;
  activation_id?: SubagentId | null;
  revision: string;
  through?: string | null;
  source_cut?: Changed | null;
  source_cut_patch?: ObservationCutDelta | null;
  canonical_foreground?: Changed5 | null;
  domain_revisions?: MapDelta | null;
  collection_cuts?: MapDelta2 | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed".
 */
export interface Changed {
  value?: ObservationReadCut | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ObservationCutDelta".
 */
export interface ObservationCutDelta {
  ledger_through?: Changed2 | null;
  transcript_total?: Changed2 | null;
  surface_revision?: Changed3 | null;
  inherited_through?: Changed4 | null;
  read?: ReadEvidenceDelta | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed2".
 */
export interface Changed2 {
  value: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed3".
 */
export interface Changed3 {
  value: SurfaceRevision;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed4".
 */
export interface Changed4 {
  value: TranscriptCursor;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ReadEvidenceDelta".
 */
export interface ReadEvidenceDelta {
  through?: Changed2 | null;
  journal?: Changed2 | null;
  transcript?: Changed2 | null;
  mutation_revision?: Changed2 | null;
  ledger_through?: Changed2 | null;
  surface_revision?: Changed3 | null;
  transcript_total?: Changed2 | null;
  pending_through?: Changed2 | null;
  pending_total?: Changed2 | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed5".
 */
export interface Changed5 {
  value?: CanonicalForegroundReadCut | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "MapDelta".
 */
export interface MapDelta {
  removed: string[];
  values: {
    [k: string]: string;
  };
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "MapDelta2".
 */
export interface MapDelta2 {
  removed: string[];
  values: {
    [k: string]: ObservationCollectionCut;
  };
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ListDelta".
 */
export interface ListDelta {
  slots: number[];
  values: ContentBinding[];
  patches?: ListItemDelta[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ListItemDelta".
 */
export interface ListItemDelta {
  base: number;
  delta: BindingDelta;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BindingDelta".
 */
export interface BindingDelta {
  path?: Changed6 | null;
  deferred?: Changed7 | null;
  content_ref?: RefDelta | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed6".
 */
export interface Changed6 {
  value: string[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed7".
 */
export interface Changed7 {
  value: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RefDelta".
 */
export interface RefDelta {
  content_revision?: SafeQuantity | null;
  readable_end?: SafeQuantity | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SafeQuantity".
 */
export interface SafeQuantity {
  value: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ListDelta2".
 */
export interface ListDelta2 {
  slots: number[];
  values: CollectionFrontier[];
  patches?: ListItemDelta2[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ListItemDelta2".
 */
export interface ListItemDelta2 {
  base: number;
  delta: FrontierDelta;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "FrontierDelta".
 */
export interface FrontierDelta {
  revision?: Changed2 | null;
  total?: Changed2 | null;
  loaded?: Changed2 | null;
  next_offset?: Changed8 | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed8".
 */
export interface Changed8 {
  value?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TranscriptDelta".
 */
export interface TranscriptDelta {
  page: RuntimeClientTranscriptPage2;
  content: ListDelta;
  collections: ListDelta2;
  deferred_entries: ListDelta3;
  entries: ListDelta4;
}
/**
 * One bounded newest-or-older page of derived transcript history.
 */
export interface RuntimeClientTranscriptPage2 {
  /**
   * Logical model steps and retained drafts at the page Journal cut.
   */
  model_recovery?: ModelRecoveryView | null;
  /**
   * The exact native source cut from which bodies and evidence were read.
   */
  source_cut?: ObservationReadCut | null;
  /**
   * Deferred bytes remain explicitly recoverable on older historical pages.
   */
  content?: ContentBinding[];
  collections?: CollectionFrontier[];
  /**
   * Native items whose structural display requires bounded further reading.
   */
  deferred_entries?: CheckpointPageItem[];
  /**
   * Last native transcript position inherited by this lineage; zero for an empty prefix.
   */
  inherited_through?: RuntimeClientTranscriptCursor | null;
  /**
   * Native whole-conversation totals, independent of this page.
   */
  statistics?: ConversationStatistics | null;
  /**
   * Items in chronological order within this page.
   */
  entries?: RuntimeClientTranscriptEntry[];
  /**
   * The exclusive cursor for the next older page.
   */
  next_cursor?: RuntimeClientTranscriptCursor | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ListDelta3".
 */
export interface ListDelta3 {
  slots: number[];
  values: CheckpointPageItem[];
  patches?: ListItemDelta3[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ListItemDelta3".
 */
export interface ListItemDelta3 {
  base: number;
  delta: null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ListDelta4".
 */
export interface ListDelta4 {
  slots: number[];
  values: RuntimeClientTranscriptEntry[];
  patches?: ListItemDelta4[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ListItemDelta4".
 */
export interface ListItemDelta4 {
  base: number;
  delta: EntryDelta;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EntryDelta".
 */
export interface EntryDelta {
  input_id?: Changed9 | null;
  inbound?: Changed10 | null;
  turn_process?: Changed11 | null;
  response_pending?: Changed7 | null;
  completed_response?: Changed12 | null;
  cursor?: Changed13 | null;
  item?: Changed14 | null;
  tool_calls?: ListDelta5 | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed9".
 */
export interface Changed9 {
  value?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed10".
 */
export interface Changed10 {
  value?: RuntimeClientInboundReceipt | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed11".
 */
export interface Changed11 {
  value?: TurnProcessView | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed12".
 */
export interface Changed12 {
  value?: CompletedResponseView | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed13".
 */
export interface Changed13 {
  value: RuntimeClientTranscriptCursor;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed14".
 */
export interface Changed14 {
  value: RuntimeClientTranscriptItem;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ListDelta5".
 */
export interface ListDelta5 {
  slots: number[];
  values: ForegroundToolExecution[];
  patches?: ListItemDelta5[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ListItemDelta5".
 */
export interface ListItemDelta5 {
  base: number;
  delta: ToolDelta;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolDelta".
 */
export interface ToolDelta {
  occurrence?: Changed15 | null;
  message_id?: Changed16 | null;
  block_index?: Changed17 | null;
  call_id?: Changed18 | null;
  metadata_ref?: Changed19 | null;
  assembly_complete?: Changed7 | null;
  result_source?: Changed20 | null;
  result_metadata_ref?: Changed19 | null;
  committed_result?: Changed21 | null;
  committed_result_deferred?: Changed7 | null;
  code_mode?: Changed22 | null;
  tool_id?: Changed23 | null;
  name?: Changed24 | null;
  state?: Changed25 | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed15".
 */
export interface Changed15 {
  value: RuntimeClientToolOccurrence;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed16".
 */
export interface Changed16 {
  value?: MessageId | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed17".
 */
export interface Changed17 {
  value: ContentBlockIndex;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed18".
 */
export interface Changed18 {
  value?: ToolCallId | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed19".
 */
export interface Changed19 {
  value?: ContentRef | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed20".
 */
export interface Changed20 {
  value?: JournalFieldRef | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed21".
 */
export interface Changed21 {
  value?: ToolExecutionResult | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed22".
 */
export interface Changed22 {
  value?: CodeModeObservation | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed23".
 */
export interface Changed23 {
  value?: ToolId | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed24".
 */
export interface Changed24 {
  value: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed25".
 */
export interface Changed25 {
  value: ForegroundToolState;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ListDelta6".
 */
export interface ListDelta6 {
  slots: number[];
  values: RuntimeClientMessageDescriptor[];
  patches?: ListItemDelta6[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ListItemDelta6".
 */
export interface ListItemDelta6 {
  base: number;
  delta: DescriptorDelta;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "DescriptorDelta".
 */
export interface DescriptorDelta {
  peer?: Changed26 | null;
  source_label?: Changed9 | null;
  agent_id?: Changed27 | null;
  input_id?: Changed9 | null;
  inbound?: Changed10 | null;
  deliveries?: Changed28 | null;
  identity?: Changed16 | null;
  locator?: Changed29 | null;
  role?: Changed24 | null;
  kind?: Changed24 | null;
  block_count?: Changed2 | null;
  tool_call_count?: Changed2 | null;
  turn_process?: Changed11 | null;
  completed_response?: Changed12 | null;
  tool_calls?: ListDelta5 | null;
  content?: ListDelta | null;
  collections?: ListDelta2 | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed26".
 */
export interface Changed26 {
  value?: RuntimeClientPeer | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed27".
 */
export interface Changed27 {
  value?: AgentId | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed28".
 */
export interface Changed28 {
  value?: RuntimeClientDeliveryHead | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed29".
 */
export interface Changed29 {
  value: CanonicalContentLocator;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CheckpointDelta".
 */
export interface CheckpointDelta {
  snapshot: SnapshotDelta;
  cursor: RuntimeClientCursor;
  read_cut: CheckpointReadCut;
  content: ContentBinding[];
  collections: CollectionFrontier[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SnapshotDelta".
 */
export interface SnapshotDelta {
  settings_evidence?: Changed30 | null;
  effective_plugins?: Changed31 | null;
  workflows?: Changed32 | null;
  conversation_id?: Changed33 | null;
  shutting_down?: Changed7 | null;
  effective_approval_mode?: Changed34 | null;
  durability_failure?: Changed35 | null;
  trace?: Changed36 | null;
  attempt?: Changed37 | null;
  inbound?: Changed38 | null;
  context?: Changed39 | null;
  capabilities?: Changed40 | null;
  resources?: Changed41 | null;
  model?: Changed42 | null;
  model_status?: Changed43 | null;
  todos?: Changed44 | null;
  goal?: Changed45 | null;
  messages?: ListDelta7 | null;
  message_descriptors?: ListDelta6 | null;
  trace_updates?: ListDelta8 | null;
  pending_interactions?: ListDelta9 | null;
  jobs?: ListDelta10 | null;
  agents?: ListDelta11 | null;
  statuses?: ListDelta12 | null;
  transcript?: TranscriptDelta | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed30".
 */
export interface Changed30 {
  value: SettingsEvidence;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed31".
 */
export interface Changed31 {
  value?: EffectivePlugins | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed32".
 */
export interface Changed32 {
  value: WorkflowSnapshot1;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowSnapshot".
 */
export interface WorkflowSnapshot1 {
  revision: string;
  runs: WorkflowRunView[];
  omitted_runs: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed33".
 */
export interface Changed33 {
  value: ConversationId;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed34".
 */
export interface Changed34 {
  value: ExecutionPermissionMode;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed35".
 */
export interface Changed35 {
  value?: RuntimeDurabilityFailure | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed36".
 */
export interface Changed36 {
  value: TracePage;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed37".
 */
export interface Changed37 {
  value?: RuntimeClientAttempt | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed38".
 */
export interface Changed38 {
  value: InboundDiagnostics1;
}
/**
 * The inbound mailbox diagnostics of the Runtime Client projection.
 *
 * A read-only view of authoritative mailbox state: it validates the
 * Issue #22 ordering contract and supports reconnect, and it can never
 * drain or mutate the mailbox.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InboundDiagnostics".
 */
export interface InboundDiagnostics1 {
  /**
   * The currently pending inbound items in runtime-assigned inbound
   * sequence order.
   */
  pending?: InboundItemView[];
  /**
   * Bounded Followup head in native admission order.
   */
  followups?: InboundItemView[];
  /**
   * Total pending Followups, including those outside the head.
   */
  followup_total?: string;
  /**
   * The latest observed finite drain boundary, when any drain occurred.
   */
  last_drain?: InboundDrainView | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed39".
 */
export interface Changed39 {
  value: RuntimeClientContextView1;
}
/**
 * The context diagnostics carried by the Runtime Client snapshot.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientContextView".
 */
export interface RuntimeClientContextView1 {
  /**
   * Independent current historical projection, including inherited activations.
   */
  projection_head?: RuntimeClientProjectionHeadView | null;
  /**
   * Latest manual operation admitted in this runtime incarnation. Never inferred
   * from a newer canonical checkpoint. Absence is insufficient evidence.
   */
  manual_compaction?: RuntimeClientManualCompaction | null;
  /**
   * Latest pre-commit diagnostic; cleared when the next compaction starts.
   */
  compaction_error?: string | null;
  /**
   * Latest native measured request or committed compacted-context estimate.
   */
  occupancy?: RuntimeClientContextOccupancy | null;
  /**
   * At most two most recently admitted asynchronous compaction operations.
   */
  compaction_operations?: RuntimeClientCompactionOperation[];
  /**
   * Latest accepted fragment, scoped to the currently active operation.
   */
  compaction_progress?: RuntimeClientCompactionProgress | null;
  /**
   * Whether the runtime currently owns a context-compaction operation.
   * This is live operation state, not inferred from token usage.
   */
  compaction_in_progress: boolean;
  /**
   * Runtime Client projection statistic: the number of committed
   * compaction completions folded into this read model. The compaction
   * generation remains the conversation-owned identity.
   */
  compaction_count: number;
  /**
   * The latest committed compaction metadata, when compaction occurred.
   */
  latest_compaction?: RuntimeClientCompactionView | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed40".
 */
export interface Changed40 {
  value: CapabilityView1;
}
/**
 * The deterministic capability projection.
 *
 * Projected from the active [`CapabilitySnapshot`]
 * ([`crate::capabilities::CapabilitySnapshot`]) plus the
 * coordinator-owned availability state (Issue #81): the revision, the
 * active Tool catalog, the complete available Tool catalog, the deterministic
 * model-visible Skill catalog, and the typed per-source availability. No
 * executors, environment paths, package-manager state, or private dependency
 * internals appear.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CapabilityView".
 */
export interface CapabilityView1 {
  /**
   * Tools selected for this capability generation, in registry order.
   */
  configured_tools: RuntimeClientTool[];
  /**
   * The active monotonic capability revision.
   */
  revision: string;
  /**
   * The active Tool catalog in registry order.
   */
  tools?: RuntimeClientTool[];
  /**
   * The complete available Tool catalog, including inactive Tools. The
   * active set above is an explicit subset; availability never implies
   * model activation.
   */
  available_tools?: RuntimeClientTool[];
  /**
   * The deterministic model-visible Skill catalog ordered by Skill name.
   * Skills hidden by `disable-model-invocation` remain runtime-owned but
   * are omitted here. Every entry includes the canonical absolute host
   * path of its `SKILL.md`.
   */
  skills?: RuntimeClientSkill[];
  /**
   * The typed availability of every evaluated optional capability
   * source, in deterministic source-identity order (Issue #81).
   */
  sources?: CapabilitySourceView[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed41".
 */
export interface Changed41 {
  value: RuntimeClientResourcesView1;
}
/**
 * The client-visible projection of one immutable runtime resource
 * generation.
 *
 * It carries identity and provenance, never content: a client that wants
 * the text of a project context file reads the file, exactly as it would
 * read a `SKILL.md`. Publishing the bytes here would create a second copy
 * of request input inside a conversation projection.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientResourcesView".
 */
export interface RuntimeClientResourcesView1 {
  /**
   * Facts copied from the same immutable generation as this revision.
   * Deferred inspection facts are loaded through finite native field pages.
   */
  inspection?: CapabilityInspection | null;
  /**
   * Identifies one immutable process-local runtime resource generation.
   *
   * This is deliberately separate from `ContextGeneration` (one context
   * assembly provenance set) and `CapabilityRevision` (one executable
   * capability set). A resource-only change may advance this revision while
   * retaining an identical capability revision.
   */
  revision?: string;
  /**
   * The runtime-loaded project instruction files, root-most to
   * workspace, in the exact order the runtime concatenated them.
   */
  context_files?: RuntimeClientContextFile[];
  /**
   * Whether an immutable agent profile/persona is frozen into this
   * generation. The persona text itself is runtime-owned request input.
   */
  agent_profile?: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed42".
 */
export interface Changed42 {
  value?: SessionModelView | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed43".
 */
export interface Changed43 {
  value?: RuntimeClientModelStatus | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed44".
 */
export interface Changed44 {
  value?: TodoSnapshot | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed45".
 */
export interface Changed45 {
  value?: RuntimeClientGoalView | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ListDelta7".
 */
export interface ListDelta7 {
  slots: number[];
  values: MessageBlock[];
  patches?: ListItemDelta3[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ListDelta8".
 */
export interface ListDelta8 {
  slots: number[];
  values: TraceLifecycle[];
  patches?: ListItemDelta3[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ListDelta9".
 */
export interface ListDelta9 {
  slots: number[];
  values: RuntimeClientInteractionHeader[];
  patches?: ListItemDelta3[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ListDelta10".
 */
export interface ListDelta10 {
  slots: number[];
  values: RuntimeClientJob[];
  patches?: ListItemDelta3[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ListDelta11".
 */
export interface ListDelta11 {
  slots: number[];
  values: RuntimeClientAgent[];
  patches?: ListItemDelta3[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ListDelta12".
 */
export interface ListDelta12 {
  slots: number[];
  values: AgentStatusView[];
  patches?: ListItemDelta3[];
}
/**
 * Providers do not expose identical token metrics; this is the stable
 * common core. Provider SDK usage objects never appear here.
 * Missing provider metrics remain absent; a reported zero is `Some(0)`.
 * These are native u64 quantities, not byte offsets. Observation transports
 * use the existing exact decimal codec without narrowing provider evidence.
 */
export interface ModelUsage1 {
  /**
   * Input tokens consumed by the request.
   */
  input_tokens?: string | null;
  /**
   * Output tokens produced by the response.
   */
  output_tokens?: string | null;
  /**
   * Total tokens, where the provider reports or can derive them.
   */
  total_tokens?: string | null;
  /**
   * Optional normalized usage details.
   */
  details?: UsageDetails | null;
}
/**
 * Finite display identity of an actionable native request. A missing body is
 * an explicit deferred source, never an empty or reconstructed Questionnaire.
 */
export interface RuntimeClientInteractionHeader1 {
  /**
   * Exact native source offset, stable for this pending lifetime.
   */
  source_offset: number;
  interaction: InteractionRef;
  source: InteractionSource;
  request_id: InteractionId;
  conversation_id: ConversationId;
  execution: InteractionExecution;
  kind: RuntimeClientInteractionKind;
  approval?: RuntimeClientApprovalSummary | null;
  body?: InteractionRequest | null;
  body_complete: boolean;
  workflow_node?: WorkflowNodeInstance | null;
  workflow_node_deferred: boolean;
  workflow_node_path?: string[] | null;
}
/**
 * The root-facing address of a conversation-local interaction.
 *
 * `InteractionId` is allocated inside one conversation/attempt domain and is
 * intentionally not globally unique. The pair is the only identity that
 * crosses a Runtime Client or parent/child routing boundary.
 */
export interface InteractionRef1 {
  /**
   * The conversation-owned semantic interaction domain.
   */
  conversation_id: string;
  /**
   * The interaction identity allocated by that conversation's coordinator.
   */
  interaction_id: string;
}
/**
 * The submitted decisions for one questionnaire. Omitted questions are
 * intentionally allowed so a user may submit a partial questionnaire.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "QuestionnaireSubmission".
 */
export interface QuestionnaireSubmission2 {
  /**
   * At most one entry per answered question.
   */
  answers: QuestionnaireAnswerEntry[];
}
/**
 * The root-facing address of a conversation-local interaction.
 *
 * `InteractionId` is allocated inside one conversation/attempt domain and is
 * intentionally not globally unique. The pair is the only identity that
 * crosses a Runtime Client or parent/child routing boundary.
 */
export interface InteractionRef2 {
  /**
   * The conversation-owned semantic interaction domain.
   */
  conversation_id: string;
  /**
   * The interaction identity allocated by that conversation's coordinator.
   */
  interaction_id: string;
}
/**
 * The bounded requested audit projection.
 */
export interface RuntimeClientTranscriptInteractionRequested {
  /**
   * Identifies one durable runtime event.
   */
  event_id: string;
  /**
   * Event timestamp.
   */
  timestamp: string;
  /**
   * Owning Attempt; absent for native Scheduled work.
   */
  attempt_id?: AttemptId | null;
  /**
   * Owning turn; absent for native Scheduled work.
   */
  turn_id?: TurnId | null;
  /**
   * Identifies one process-owned native human interaction.
   *
   * Interaction identities are derived from the conversation runtime's
   * non-reused [`AttemptId`] domain plus an ordinal owned by the
   * interaction coordinator.  They are deliberately not allocated from
   * a process-local counter alone: a response retained by a client from a
   * crashed process can therefore never name a different interaction in a
   * restarted runtime.
   */
  interaction_id: string;
  /**
   * Bounded durable subject.
   */
  subject:
    | {
        review: ReviewSpecification;
        type: 'review';
      }
    | {
        /**
         * Caller correlation for one native invocation. Capability source is
         * independently represented by [`ToolOrigin`].
         */
        invocation_id:
          | {
              call_id: ToolCallId;
              caller: 'agent';
            }
          | {
              node: WorkflowNodeInstance;
              /**
               * Which call of the visit: 0, then one more per retry, so each call
               * is its own invocation with its own approval and events.
               */
              retry?: number;
              caller: 'workflow';
            }
          | {
              attempt_id: AttemptId;
              parent: ToolCallOccurrenceRef;
              child_sequence: number;
              caller: 'programmatic';
            };
        /**
         * Identifies a tool definition in the capability set.
         */
        tool_id: string;
        /**
         * The model-facing tool name.
         */
        tool_name: string;
        /**
         * The digest of the canonical model-issued arguments.
         */
        arguments_digest: string;
        /**
         * The bounded policy explanation shown to the client.
         */
        reason: string;
        type: 'approval';
      }
    | {
        invocation_id: ToolInvocationId;
        requester: InteractionRequester;
        questionnaire: QuestionnaireSpecification1;
        type: 'questionnaire';
      };
}
/**
 * The bounded settled audit projection.
 */
export interface RuntimeClientTranscriptInteractionSettled {
  /**
   * Identifies one durable runtime event.
   */
  event_id: string;
  /**
   * Event timestamp.
   */
  timestamp: string;
  /**
   * Owning Attempt; absent for native Scheduled work.
   */
  attempt_id?: AttemptId | null;
  /**
   * Owning turn; absent for native Scheduled work.
   */
  turn_id?: TurnId | null;
  /**
   * Identifies one process-owned native human interaction.
   *
   * Interaction identities are derived from the conversation runtime's
   * non-reused [`AttemptId`] domain plus an ordinal owned by the
   * interaction coordinator.  They are deliberately not allocated from
   * a process-local counter alone: a response retained by a client from a
   * crashed process can therefore never name a different interaction in a
   * restarted runtime.
   */
  interaction_id: string;
  /**
   * Bounded durable settlement.
   */
  settlement:
    | {
        response: ReviewResponse;
        type: 'reviewed';
      }
    | {
        kind: ToolDeadlineKind;
        type: 'deadline_expired';
      }
    | {
        type: 'approved';
      }
    | {
        /**
         * The bounded client-facing denial reason.
         */
        reason: string;
        type: 'denied';
      }
    | {
        submission: QuestionnaireSubmission1;
        type: 'questionnaire_submitted';
      }
    | {
        type: 'questionnaire_declined';
      }
    | {
        /**
         * Why an operation was cancelled.
         */
        reason:
          | 'user_requested'
          | 'runtime_shutdown'
          | 'parent_cancelled'
          | 'subagent_execution_deadline_exceeded';
        type: 'cancelled';
      };
}
/**
 * The bounded configuration change item.
 */
export interface RuntimeClientTranscriptConfigurationApplied {
  /**
   * Identifies one durable runtime event.
   */
  event_id: string;
  /**
   * Event timestamp.
   */
  timestamp: string;
  change: ConfigurationChange2;
  instructions: ContentRef1;
  catalog: ContentRef2;
}
/**
 * The typed semantic summary of one actual configuration commit.
 *
 * Recorded once per commit that changed something; never for preparation,
 * a file notification or a commit with no effective semantic change. It
 * names what changed, not the bodies: the exact prompt and Tool schemas a
 * request used remain in that request's own immutable snapshot.
 */
export interface ConfigurationChange2 {
  reason: ConfigurationChangeReason;
  /**
   * The Session binding revision this commit replaced.
   */
  previous_binding_revision: string;
  /**
   * The Session binding revision this commit installed.
   */
  binding_revision: string;
  /**
   * The changed domains, in their stable order.
   */
  domains: ConfigurationDomain[];
  tools: NamedChanges;
  skills: NamedChanges;
  /**
   * The byte length of the effective system instructions this commit
   * installed. The fact retains them exactly, readable in bounded ranges
   * even when no request ever used them.
   */
  instructions_bytes: string;
  /**
   * The byte length of the retained JSON catalog of every Tool and Skill
   * this commit added, changed or removed, with their before and after
   * states.
   */
  catalog_bytes: string;
}
/**
 * The exact effective instructions the commit installed, read in
 * bounded ranges through `content_read`.
 */
export interface ContentRef1 {
  conversation_id: ConversationId;
  source: ContentSource;
  representation: ContentRepresentation;
  /**
   * Immutable sources use revision 1. For `LivePublicationPrefix` this is
   * the committed frame sequence plus one, with exact H verified against
   * the retained staging frontier index and projection release cut.
   */
  content_revision: number;
  readable_end: number;
}
/**
 * The JSON catalog of the Tools and Skills the commit affected (before
 * and after),
 * read in bounded ranges through `content_read`.
 */
export interface ContentRef2 {
  conversation_id: ConversationId;
  source: ContentSource;
  representation: ContentRepresentation;
  /**
   * Immutable sources use revision 1. For `LivePublicationPrefix` this is
   * the committed frame sequence plus one, with exact H verified against
   * the retained staging frontier index and projection release cut.
   */
  content_revision: number;
  readable_end: number;
}
/**
 * The context diagnostics carried by the Runtime Client snapshot.
 */
export interface RuntimeClientContextView2 {
  /**
   * Independent current historical projection, including inherited activations.
   */
  projection_head?: RuntimeClientProjectionHeadView | null;
  /**
   * Latest manual operation admitted in this runtime incarnation. Never inferred
   * from a newer canonical checkpoint. Absence is insufficient evidence.
   */
  manual_compaction?: RuntimeClientManualCompaction | null;
  /**
   * Latest pre-commit diagnostic; cleared when the next compaction starts.
   */
  compaction_error?: string | null;
  /**
   * Latest native measured request or committed compacted-context estimate.
   */
  occupancy?: RuntimeClientContextOccupancy | null;
  /**
   * At most two most recently admitted asynchronous compaction operations.
   */
  compaction_operations?: RuntimeClientCompactionOperation[];
  /**
   * Latest accepted fragment, scoped to the currently active operation.
   */
  compaction_progress?: RuntimeClientCompactionProgress | null;
  /**
   * Whether the runtime currently owns a context-compaction operation.
   * This is live operation state, not inferred from token usage.
   */
  compaction_in_progress: boolean;
  /**
   * Runtime Client projection statistic: the number of committed
   * compaction completions folded into this read model. The compaction
   * generation remains the conversation-owned identity.
   */
  compaction_count: number;
  /**
   * The latest committed compaction metadata, when compaction occurred.
   */
  latest_compaction?: RuntimeClientCompactionView | null;
}
/**
 * The context diagnostics carried by the Runtime Client snapshot.
 */
export interface RuntimeClientContextView3 {
  /**
   * Independent current historical projection, including inherited activations.
   */
  projection_head?: RuntimeClientProjectionHeadView | null;
  /**
   * Latest manual operation admitted in this runtime incarnation. Never inferred
   * from a newer canonical checkpoint. Absence is insufficient evidence.
   */
  manual_compaction?: RuntimeClientManualCompaction | null;
  /**
   * Latest pre-commit diagnostic; cleared when the next compaction starts.
   */
  compaction_error?: string | null;
  /**
   * Latest native measured request or committed compacted-context estimate.
   */
  occupancy?: RuntimeClientContextOccupancy | null;
  /**
   * At most two most recently admitted asynchronous compaction operations.
   */
  compaction_operations?: RuntimeClientCompactionOperation[];
  /**
   * Latest accepted fragment, scoped to the currently active operation.
   */
  compaction_progress?: RuntimeClientCompactionProgress | null;
  /**
   * Whether the runtime currently owns a context-compaction operation.
   * This is live operation state, not inferred from token usage.
   */
  compaction_in_progress: boolean;
  /**
   * Runtime Client projection statistic: the number of committed
   * compaction completions folded into this read model. The compaction
   * generation remains the conversation-owned identity.
   */
  compaction_count: number;
  /**
   * The latest committed compaction metadata, when compaction occurred.
   */
  latest_compaction?: RuntimeClientCompactionView | null;
}
/**
 * The context diagnostics carried by the Runtime Client snapshot.
 */
export interface RuntimeClientContextView4 {
  /**
   * Independent current historical projection, including inherited activations.
   */
  projection_head?: RuntimeClientProjectionHeadView | null;
  /**
   * Latest manual operation admitted in this runtime incarnation. Never inferred
   * from a newer canonical checkpoint. Absence is insufficient evidence.
   */
  manual_compaction?: RuntimeClientManualCompaction | null;
  /**
   * Latest pre-commit diagnostic; cleared when the next compaction starts.
   */
  compaction_error?: string | null;
  /**
   * Latest native measured request or committed compacted-context estimate.
   */
  occupancy?: RuntimeClientContextOccupancy | null;
  /**
   * At most two most recently admitted asynchronous compaction operations.
   */
  compaction_operations?: RuntimeClientCompactionOperation[];
  /**
   * Latest accepted fragment, scoped to the currently active operation.
   */
  compaction_progress?: RuntimeClientCompactionProgress | null;
  /**
   * Whether the runtime currently owns a context-compaction operation.
   * This is live operation state, not inferred from token usage.
   */
  compaction_in_progress: boolean;
  /**
   * Runtime Client projection statistic: the number of committed
   * compaction completions folded into this read model. The compaction
   * generation remains the conversation-owned identity.
   */
  compaction_count: number;
  /**
   * The latest committed compaction metadata, when compaction occurred.
   */
  latest_compaction?: RuntimeClientCompactionView | null;
}
/**
 * The tool-call identity and metadata known at start.
 */
export interface RuntimeClientToolCall {
  id?: ToolCallId | null;
  tool_id?: ToolId | null;
  name: string;
  arguments?: unknown;
  metadata_ref?: ContentRef | null;
}
/**
 * The fully assembled tool call.
 */
export interface RuntimeClientToolCall1 {
  id?: ToolCallId | null;
  tool_id?: ToolId | null;
  name: string;
  arguments?: unknown;
  metadata_ref?: ContentRef | null;
}
/**
 * A bounded structured progress notification of one tool execution.
 *
 * Progress is an execution fact, never canonical message history. All
 * fields are optional; an empty `ToolProgress` is a bare tick. The progress
 * message text is bounded by [`MAX_PROGRESS_MESSAGE_BYTES`].
 *
 * [`MAX_PROGRESS_MESSAGE_BYTES`]: crate::tools::limits::MAX_PROGRESS_MESSAGE_BYTES
 */
export interface ToolProgress1 {
  /**
   * A short human-readable progress message, when there is one.
   */
  message?: string | null;
  /**
   * Completed units, when a total is known.
   */
  completed?: number | null;
  /**
   * Total units, when known.
   */
  total?: number | null;
}
/**
 * The normalized outcome of one tool execution.
 *
 * `ToolMessageBlock` composes this type instead of duplicating its fields,
 * keeping one source of truth for tool results.
 */
export interface ToolExecutionResult3 {
  /**
   * Accepted Todo replacements in native child admission order. Persisted
   * as message metadata, outside tool-owned model content.
   */
  todo_effects?: TodoEffect[];
  /**
   * Immutable native Workflow identity on the existing outer result.
   * Historical identity only: no execution state or continuation authority.
   * Its retention is exactly that of this result, never a separate registry.
   */
  workflow?: WorkflowToolReceipt | null;
  /**
   * Typed execution status, including unknown external outcomes.
   */
  status:
    | {
        type: 'success';
      }
    | {
        /**
         * Human-readable error message.
         */
        error: string;
        type: 'failed';
      }
    | {
        /**
         * The policy or human-readable approval reason.
         */
        reason: string;
        type: 'denied';
      }
    | {
        /**
         * Why an operation was cancelled.
         */
        reason:
          | 'user_requested'
          | 'runtime_shutdown'
          | 'parent_cancelled'
          | 'subagent_execution_deadline_exceeded';
        /**
         * Whether cancellation won before executor start or while execution
         * was already in flight.
         */
        phase: 'before_start' | 'during_execution';
        type: 'cancelled';
      }
    | {
        type: 'timed_out';
      }
    | {
        /**
         * A producer-owned diagnostic describing why certainty is
         * unavailable. It is rendered into the bounded model-facing
         * projection and is never parsed to decide semantics; the typed
         * variant itself is the certainty claim.
         */
        detail: string;
        type: 'outcome_unknown';
      };
  /**
   * Tool-owned result content.
   *
   * This content is TOOL-OWNED: [`ToolResultContent::Json`] is arbitrary
   * tool-owned structured data, and the runtime never infers semantics
   * from its property names. rustX reserves no ordinary JSON field names;
   * runtime-owned facts live in the typed fields of this struct. A
   * provider-independent, bounded model-facing representation is produced
   * by [`Self::model_facing_projection`]; producers do not append runtime
   * status or managed-output continuation text here.
   */
  content?: ToolResultContent[];
  /**
   * Execution duration in integer milliseconds (stable for persistence).
   */
  duration_ms: string;
  /**
   * Process exit code where the tool executed a process.
   */
  exit_code?: number | null;
  /**
   * Immutable managed Artifact references produced by the execution.
   */
  artifacts?: FileReference[];
  /**
   * Sealed Present deliveries, including successful child invocations retained
   * by their canonical outer result even when that outer call fails.
   */
  deliveries?: SessionFileReference[];
  /**
   * Truncation metadata where output was truncated.
   */
  truncation?: TruncationState | null;
  /**
   * Runtime-owned managed textual-output continuation metadata: where
   * the complete — or honestly partial — textual output of this result
   * lives in the conversation's managed tool-output store (Issue #86).
   * Absent for results whose output fits the model-facing content.
   *
   * This is the one typed source of truth for complete-vs-partial
   * managed output; producers never encode these facts as magic
   * properties of tool-owned JSON, and generic runtime publication code
   * consumes only this typed field, never arbitrary JSON keys.
   */
  managed_output?: ManagedOutputContinuation | null;
}
/**
 * The structured Agent Status view of one composition.
 *
 * Derived from the exact composed status the model path consumed: the
 * structured sections and the canonical rendered representation originate
 * from the same composition, so a client never parses the rendered text
 * to recover structure and never triggers a second composition.
 *
 * The view also carries the runtime facts that place the composition in
 * conversation order: the eligible
 * [`opportunities`](Self::opportunities), each with the durable identity it
 * was established against. Placement is a runtime fact because only the
 * runtime knows it, and it is frozen where it is determined rather than
 * reconstructed downstream; how a client draws a status at that place is
 * presentation and stays entirely outside this type.
 */
export interface AgentStatusView1 {
  /**
   * Identifies one attempt to execute an agent manifest.
   */
  attempt_id: string;
  /**
   * The turn number of the request preparation.
   */
  turn: number;
  /**
   * The canonical Agent Status User message described by this view. It is
   * the stable identity of the composition: observing the same
   * `status_message_id` twice describes one composition, never two.
   */
  status_message_id?: MessageId | null;
  source_locator?: CanonicalContentLocator | null;
  request_id?: RequestId | null;
  rendered_ref?: ContentRef | null;
  opportunities: AgentStatusOpportunityView;
  /**
   * The ordered structured sections.
   */
  sections: RuntimeClientStatusSection[];
  /**
   * The canonical rendered representation, derived from the same
   * composition as the sections.
   *
   * It exists for diagnostics and for proving that a client and the model
   * saw one composition. It is **not** a presentation source: a client
   * renders [`sections`](Self::sections) and never parses this text back
   * into structure.
   */
  rendered: string;
}
/**
 * Inbound information supplied to the current agent.
 *
 * A `UserMessageBlock` does not necessarily mean a human spoke: it is the
 * canonical home for anything inbound, including messages from other agents
 * (with [`UserSource::Agent`] provenance). Compaction summaries instead belong
 * to immutable model-context checkpoints. An inbound block
 * must never become `AssistantMessageBlock` or `ToolMessageBlock`, which are
 * reserved for output and actions of the current agent.
 */
export interface UserMessageBlock2 {
  /**
   * Identifies a committed canonical message block.
   */
  id: string;
  /**
   * The inbound content.
   */
  content: UserContentBlock[];
  /**
   * Provenance: who supplied the inbound information.
   */
  source:
    | 'human'
    | {
        agent: {
          /**
           * Identifies an Agent independently of its finite activations.
           * For a continuable child, this is the durable Agent-domain identity of
           * its child Conversation and remains unchanged across resume.
           */
          agent_id: string;
        };
      }
    | {
        session: {
          session_id: string;
          name: string;
        };
      }
    | 'fleet'
    | 'external_system'
    | 'runtime'
    | {
        extension: {
          /**
           * The stable logical key of one certified extension.
           *
           * Package/content attestation is intentionally not part of this type.  A
           * package may be upgraded while preserving its logical ordering identity;
           * the assembly generation records the attestation separately.
           */
          contributor: string;
        };
      };
  /**
   * Typed kind of inbound information.
   */
  kind?:
    | 'actionable'
    | 'inject'
    | 'required_result'
    | 'queued_message'
    | {
        goal_continuation: GoalRef;
      }
    | 'message'
    | {
        context: ContextKind;
      };
  /**
   * The persisted UTC instant associated with the inbound message, when
   * the producer supplied one.
   *
   * An ordinary asynchronously delivered inbound message
   * ([`InboundKind::Message`]) carries the persisted instant of its
   * delivery; the producer supplies the original timestamp explicitly and
   * no wall-clock time is fabricated. Messages without a producer timestamp
   * remain representable: the field
   * defaults to `None` on deserialization and is omitted from the
   * canonical encoding while absent.
   */
  timestamp?: string | null;
}
/**
 * The external background execution read model.
 *
 * Projected from the authoritative [`ConversationBackgroundRegistry`](crate::tools::background::ConversationBackgroundRegistry); the
 * container shape belongs to the Runtime Client protocol while the
 * lifecycle, progress, and result leaf types are stable runtime-owned
 * value contracts. No internal task handles or process ids ever appear.
 */
export interface RuntimeClientJob1 {
  deferred_fields?: string[][];
  /**
   * Native Bash presentation, derived from the canonical invocation.
   */
  bash?: BashPresentation | null;
  /**
   * The detached runtime execution identity.
   */
  job_id: string;
  /**
   * Session handle for supervised output and stop operations.
   */
  handle: string;
  /**
   * The canonical tool identity.
   */
  tool_id?: ToolId | null;
  /**
   * The model-facing tool name.
   */
  tool_name: string;
  /**
   * The authoritative lifecycle state.
   */
  state:
    | 'starting'
    | 'running'
    | 'cancelling'
    | 'publishing_terminal'
    | 'succeeded'
    | 'failed'
    | 'denied'
    | 'cancelled'
    | 'timed_out'
    | 'outcome_unknown';
  /**
   * The latest bounded progress, when any was reported.
   */
  progress?: ToolProgress | null;
  /**
   * The bounded terminal result, when terminal.
   */
  result?: ToolExecutionResult | null;
}
/**
 * One durable child Agent, keyed by `agent_id` across every activation.
 *
 * The registry owns lifecycle arbitration. Journal ownership facts rebuild
 * identity and activation correlation; canonical child history owns content.
 * `activation_id` identifies the latest activation, while `current_activation`
 * is absent when inactive or reserving the next activation. Neither replaces
 * the stable Agent identity. Activity is bounded observation, never authority.
 */
export interface RuntimeClientAgent1 {
  once?: boolean;
  deferred_fields?: string[][];
  title: string;
  parent_agent_id: AgentId;
  /**
   * Identifies one finite activation owned by an Agent, or one finite
   * Workflow child execution.
   *
   * Repeated native Agent activations have distinct `SubagentId`s while
   * retaining the same durable `AgentId`. This is not an OS pid: process
   * identity or PID reuse can never establish durable ownership or proof
   * of physical settlement.
   */
  activation_id: string;
  /**
   * Identifies an Agent independently of its finite activations.
   * For a continuable child, this is the durable Agent-domain identity of
   * its child Conversation and remains unchanged across resume.
   */
  agent_id: string;
  /**
   * The child's own durable conversation identity.
   */
  child_conversation_id: string;
  /**
   * The canonical named-agent identity frozen at start (Issue #144).
   */
  agent: string;
  /**
   * The deterministic definition digest frozen at start (Issue #144).
   *
   * A client observing an already-running child sees the definition it
   * actually started with, so a later configuration adoption that redefines the
   * same agent name can never be mistaken for a change to that child.
   */
  definition_digest: string;
  /**
   * The deterministic **effective execution profile** digest frozen at
   * child start (Issue #258).
   *
   * It distinguishes two children of one named agent that an authorized
   * invocation override specialized differently — the same
   * `definition_digest`, different effective tools, Skills, or extensions.
   * It is committed with durable ownership, so it survives a restart
   * unchanged and a recovery-projected child reports the same value a live
   * one does.
   *
   * It is a bounded correlation identity and nothing more: no effective
   * selection, prompt, Skill body, or materialization detail is projected
   * with it, and no authority decision reads it.
   */
  profile_digest: string;
  /**
   * The authoritative lifecycle state.
   */
  state: ('admitting' | 'active' | 'stopping' | 'inactive') | 'unavailable';
  current_activation?: SubagentId | null;
  activation_state: SubagentState;
  /**
   * The bounded terminal failure/cancellation diagnostic, once known.
   *
   * A successful child's answer content never appears here (Issue
   * #178): the durable terminal inbound publication is the one result
   * channel.
   */
  detail?: string | null;
  observation: SubagentObservation;
  /**
   * The redacted execution profile frozen at child start (Issue #178);
   * `None` for recovery-projected records. Named `execution_profile`
   * on the wire: the bare `profile` key was the obsolete pre-#144
   * profile-name field and stays retired.
   */
  execution_profile?: SubagentExecutionProfile | null;
  /**
   * When the ownership committed; clients derive elapsed time from it.
   */
  started_at: string;
  /**
   * The Session execution binding this Agent froze at creation.
   */
  workspace: string;
}
/**
 * The deterministic capability projection.
 *
 * Projected from the active [`CapabilitySnapshot`]
 * ([`crate::capabilities::CapabilitySnapshot`]) plus the
 * coordinator-owned availability state (Issue #81): the revision, the
 * active Tool catalog, the complete available Tool catalog, the deterministic
 * model-visible Skill catalog, and the typed per-source availability. No
 * executors, environment paths, package-manager state, or private dependency
 * internals appear.
 */
export interface CapabilityView2 {
  /**
   * Tools selected for this capability generation, in registry order.
   */
  configured_tools: RuntimeClientTool[];
  /**
   * The active monotonic capability revision.
   */
  revision: string;
  /**
   * The active Tool catalog in registry order.
   */
  tools?: RuntimeClientTool[];
  /**
   * The complete available Tool catalog, including inactive Tools. The
   * active set above is an explicit subset; availability never implies
   * model activation.
   */
  available_tools?: RuntimeClientTool[];
  /**
   * The deterministic model-visible Skill catalog ordered by Skill name.
   * Skills hidden by `disable-model-invocation` remain runtime-owned but
   * are omitted here. Every entry includes the canonical absolute host
   * path of its `SKILL.md`.
   */
  skills?: RuntimeClientSkill[];
  /**
   * The typed availability of every evaluated optional capability
   * source, in deterministic source-identity order (Issue #81).
   */
  sources?: CapabilitySourceView[];
}
/**
 * The deterministic capability projection.
 *
 * Projected from the active [`CapabilitySnapshot`]
 * ([`crate::capabilities::CapabilitySnapshot`]) plus the
 * coordinator-owned availability state (Issue #81): the revision, the
 * active Tool catalog, the complete available Tool catalog, the deterministic
 * model-visible Skill catalog, and the typed per-source availability. No
 * executors, environment paths, package-manager state, or private dependency
 * internals appear.
 */
export interface CapabilityView3 {
  /**
   * Tools selected for this capability generation, in registry order.
   */
  configured_tools: RuntimeClientTool[];
  /**
   * The active monotonic capability revision.
   */
  revision: string;
  /**
   * The active Tool catalog in registry order.
   */
  tools?: RuntimeClientTool[];
  /**
   * The complete available Tool catalog, including inactive Tools. The
   * active set above is an explicit subset; availability never implies
   * model activation.
   */
  available_tools?: RuntimeClientTool[];
  /**
   * The deterministic model-visible Skill catalog ordered by Skill name.
   * Skills hidden by `disable-model-invocation` remain runtime-owned but
   * are omitted here. Every entry includes the canonical absolute host
   * path of its `SKILL.md`.
   */
  skills?: RuntimeClientSkill[];
  /**
   * The typed availability of every evaluated optional capability
   * source, in deterministic source-identity order (Issue #81).
   */
  sources?: CapabilitySourceView[];
}
/**
 * The client-visible projection of one immutable runtime resource
 * generation.
 *
 * It carries identity and provenance, never content: a client that wants
 * the text of a project context file reads the file, exactly as it would
 * read a `SKILL.md`. Publishing the bytes here would create a second copy
 * of request input inside a conversation projection.
 */
export interface RuntimeClientResourcesView2 {
  /**
   * Facts copied from the same immutable generation as this revision.
   * Deferred inspection facts are loaded through finite native field pages.
   */
  inspection?: CapabilityInspection | null;
  /**
   * Identifies one immutable process-local runtime resource generation.
   *
   * This is deliberately separate from `ContextGeneration` (one context
   * assembly provenance set) and `CapabilityRevision` (one executable
   * capability set). A resource-only change may advance this revision while
   * retaining an identical capability revision.
   */
  revision?: string;
  /**
   * The runtime-loaded project instruction files, root-most to
   * workspace, in the exact order the runtime concatenated them.
   */
  context_files?: RuntimeClientContextFile[];
  /**
   * Whether an immutable agent profile/persona is frozen into this
   * generation. The persona text itself is runtime-owned request input.
   */
  agent_profile?: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ProjectionMetadata".
 */
export interface ProjectionMetadata {
  read_cut: CheckpointReadCut;
  collections: CollectionFrontier[];
  content: ContentBinding[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentStatistics".
 */
export interface AgentStatistics {
  statistics: ConversationStatistics;
  occupancy?: RuntimeClientContextOccupancy | null;
  duration: AgentDuration;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentDuration".
 */
export interface AgentDuration {
  /**
   * Sum of this child's closed working intervals, excluding inactive gaps.
   */
  settled_ms: string;
  /**
   * Last interval, if its terminal event has not been observed.
   */
  active?: AgentActiveInterval | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentActiveInterval".
 */
export interface AgentActiveInterval {
  started_at: string;
  /**
   * Last durable evidence. Non-running children freeze here, including recovery.
   */
  observed_at: string;
  /**
   * Authoritative live lifecycle, never inferred from a missing terminal.
   */
  running: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ServerCapabilities".
 */
export interface ServerCapabilities {
  upload_policy: UploadPolicy;
  multi_session: boolean;
  shared_writable_clients: boolean;
  headless_interactions: boolean;
  /**
   * Ordinary trusted clients may read committed deliveries. Native resource,
   * provenance, size and connection-lifetime checks still apply.
   */
  delivery_access: boolean;
  experimental_methods: string[];
}
/**
 * Transport flow control, independent of image and control-frame limits.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "UploadPolicy".
 */
export interface UploadPolicy {
  max_concurrent_transfers: number;
  max_chunk_bytes: number;
}
/**
 * Bounded authoritative metadata for one Session.
 *
 * The graph is deliberately not embedded here. Callers that need the graph
 * use the bounded tree page seam below, so `/session`, switch results, and
 * restart metadata never materialize every historical node.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionSnapshot".
 */
export interface SessionSnapshot {
  /**
   * Session identity.
   */
  id: string;
  /**
   * The user-defined display name, when this Session has one.
   *
   * A Session is born unnamed. The name is display metadata a user
   * chooses, never an identity: nothing resolves a Session by it, and an
   * unnamed Session is a complete, ordinary Session.
   */
  name?: string | null;
  /**
   * Automatic label, with local or inherited generation provenance.
   */
  generated_title?: SessionGeneratedTitle | null;
  /**
   * Creation instant.
   */
  created_at: string;
  /**
   * Last metadata/active-node publication instant.
   */
  updated_at: string;
  /**
   * The active node selected in this Session.
   */
  active_node: string;
  /**
   * The conversation owned by the active node.
   */
  active_conversation_id: string;
  /**
   * Number of persisted nodes, useful metadata for a bounded tree view.
   */
  node_count: number;
}
/**
 * Saved automatic display metadata, independent of a user's chosen name.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionGeneratedTitle".
 */
export interface SessionGeneratedTitle {
  text: string;
  provenance: SessionTitleProvenance;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EditorPage".
 */
export interface EditorPage {
  locator: EditorLocator;
  block_index: number;
  chunk?: ContentChunk | null;
  upload?: UploadReceipt | null;
  next_block?: number | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ContentChunk".
 */
export interface ContentChunk {
  content_ref: ContentRef;
  offset: number;
  data_base64: string;
  end_offset: number;
  readable_end: number;
  next_offset?: number | null;
  complete: boolean;
}
/**
 * Session catalog surfaces carry the exact active-node status without one
 * client RPC or transcript attachment per sidebar row.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionSummary".
 */
export interface SessionSummary {
  /**
   * Native execution ownership generation, encoded as an exact decimal integer.
   * Changes only when active-node ownership is replaced; never a display timestamp.
   */
  ownership_generation: string;
  /**
   * Canonical durable Session cwd, projected without loading a runtime.
   */
  cwd: string;
  /**
   * Session identity.
   */
  id: string;
  /**
   * The user-defined display name, when this Session has one.
   */
  name?: string | null;
  /**
   * Automatic label; manual name takes precedence when both are present.
   */
  generated_title?: SessionGeneratedTitle | null;
  /**
   * The first ordinary user message of this Session's root lineage,
   * bounded to one line. It labels a row without a saved name/title, and
   * it is the client-facing projection of the persisted
   * `display_preview`: the catalog stores the derived line so listing,
   * pagination, and search never open a conversation store. `None` is
   * legitimate — no ordinary user message exists yet, or the first one
   * has no renderable text — and yields the client-side identity
   * fallback.
   */
  preview?: string | null;
  /**
   * Latest committed human-message time, or creation time for a new Session.
   */
  updated_at: string;
  /**
   * Active node in the session.
   */
  active_node: string;
  /**
   * A Session with multiple nodes can expose message versions.
   */
  has_branches?: boolean;
  thread_id: ConversationId;
  thread_status?: ThreadStatusEntry | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionNodeObservation".
 */
export interface SessionNodeObservation {
  ordinal: string;
  id: SessionNodeId;
  parent?: SessionNodeId | null;
  conversation_id: ConversationId;
  origin: SessionNodeOriginObservation;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionNodeValueChunk".
 */
export interface SessionNodeValueChunk {
  reference: SessionNodeValueRef;
  offset: number;
  bytes_base64: string;
  readable_end: number;
  next_offset?: number | null;
}
/**
 * One historical native Surface boundary, with a finite immutable canonical locator.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionUserMessageBoundaryObservation".
 */
export interface SessionUserMessageBoundaryObservation {
  surface_revision: SurfaceRevision;
  locator: CanonicalContentLocator;
  message?: UserMessageBlock | null;
  block_count: string;
  content: ContentBinding[];
  collections: CollectionFrontier[];
}
/**
 * Exact coordinates of a human message in a particular Session node.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionMessageVersion".
 */
export interface SessionMessageVersion {
  node_id: SessionNodeId;
  conversation_id: ConversationId;
  /**
   * Inline identity when it fits the native 256-byte locator budget.
   */
  message_id?: MessageId | null;
  surface_revision: SurfaceRevision;
  boundary: CanonicalContentLocator;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionMessageVersionsPage".
 */
export interface SessionMessageVersionsPage {
  versions: SessionMessageVersionFamily[];
  next_offset?: number | null;
}
/**
 * A version pager for a prompt present in the requested lineage.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionMessageVersionFamily".
 */
export interface SessionMessageVersionFamily {
  current: SessionMessageVersion;
  current_index: number;
  total: number;
  previous?: SessionMessageVersion | null;
  next?: SessionMessageVersion | null;
}
/**
 * Confirmation metadata; counts include the complete native ownership graph.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientSessionDeletePreview".
 */
export interface RuntimeClientSessionDeletePreview {
  session_id: SessionId;
  /**
   * Display name, truncated to at most 256 Unicode scalar values.
   */
  name?: string | null;
  target_revision: string;
  owned_node_count: number;
  owned_conversation_count: number;
  owned_child_count: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CheckpointValueChunk".
 */
export interface CheckpointValueChunk {
  representation: CheckpointValueRepresentation;
  cut: CheckpointReadCut;
  domain: string;
  item_offset: number;
  path: string[];
  offset: number;
  bytes_base64: string;
  next_offset?: number | null;
  readable_end: number;
}
/**
 * Compact header describing an immutable snapshot bound to one Workflow run.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowRunSnapshotHeader".
 */
export interface WorkflowRunSnapshotHeader {
  run_id: WorkflowRunId;
  workflow_id: WorkflowId;
  program_digest: string;
  source_revision: string;
  snapshot_digest: string;
  has_source_presentation: boolean;
  byte_length: number;
  sha256: string;
}
/**
 * Bounded chunk of an immutable run snapshot document.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowRunSnapshotChunk".
 */
export interface WorkflowRunSnapshotChunk {
  offset: number;
  data: string;
  next_offset?: number | null;
}
/**
 * Actual admitted nodes at one immutable Journal cut, not the program's nodes.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowTraceNode".
 */
export interface WorkflowTraceNode {
  id: string;
  instance: WorkflowNodeInstance;
  kind?: WorkflowNodeKind | null;
  state: WorkflowNodeTraceState;
  timing: TraceTiming;
  input?: TraceFieldSource | null;
  output?: TraceFieldSource | null;
  /**
   * Schema in the originating request’s frozen catalog for this Tool node.
   */
  definition?: TraceFieldSource | null;
  input_preview?: string | null;
  output_preview?: string | null;
  input_omitted: boolean;
  output_omitted: boolean;
  /**
   * Exact admission identity retained at this cut; grants no child access.
   */
  child?: SubagentId | null;
  /**
   * Present only after the same concrete visit's ownership fact commits.
   */
  child_agent_id?: AgentId | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EffectiveValueChunk".
 */
export interface EffectiveValueChunk {
  reference: EffectiveFieldRef;
  offset: number;
  end_offset: number;
  data_base64: string;
  next_offset?: number | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EffectivePage".
 */
export interface EffectivePage {
  revision: string;
  field: EffectiveFieldName;
  kind: string;
  total: number;
  items: EffectivePageItem[];
  next_offset?: number | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EffectivePageItem".
 */
export interface EffectivePageItem {
  index: number;
  value?: unknown;
  reference?: EffectiveFieldRef | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginInventoryPage".
 */
export interface PluginInventoryPage {
  target: PluginListTarget;
  authority: PluginObservation;
  revision: string;
  document_revision?: string | null;
  directory_revision?: string | null;
  session?: PluginSessionApplication | null;
  diagnostics: PluginDiagnostic[];
  data: PluginInventoryItem[];
  next_cursor?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginSessionApplication".
 */
export interface PluginSessionApplication {
  session_id: SessionId;
  settings_revision: number;
  desired_application?: ApplicationIdentity | null;
  capability_unit?: UnitApplication | null;
  adopted_binding_revision?: string | null;
}
/**
 * Source attempt identity is independent of both content and execution version.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ApplicationIdentity".
 */
export interface ApplicationIdentity {
  /**
   * None means immutable input capture failed; no source revision is fabricated.
   */
  input_revision?: string | null;
  attempt: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginDiagnostic".
 */
export interface PluginDiagnostic {
  boundary: PluginBoundary;
  code: PluginDiagnosticCode;
  severity: PluginSeverity;
  relative_location: string;
  field?: string | null;
  message: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginInventoryEntry".
 */
export interface PluginInventoryEntry {
  binding: PluginBindingKey;
  metadata?: PluginMetadata | null;
  installation?: PluginRef | null;
  installation_revision?: string | null;
  refresh_revision?: string | null;
  owner?: PluginBindingScope | null;
  relationship: PluginRelationship;
  shadowed_scopes: PluginBindingScope[];
  desired_enabled: boolean;
  effective_ref?: PluginRef | null;
  authored?: PluginPackageLayer | null;
  local_override?: SessionPluginOverride | null;
  global_binding?: PluginBindingKey | null;
  disabled_resources?: string[];
  skill_count: number;
  mcp_count: number;
  diagnostics: PluginDiagnostic[];
  application?: PluginBindingApplication | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginMetadata".
 */
export interface PluginMetadata {
  category?: string | null;
  icon?: string | null;
  name: string;
  version?: string | null;
  description?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginBindingApplication".
 */
export interface PluginBindingApplication {
  adopted_ref?: PluginRef | null;
  applied_to_session?: boolean | null;
  state: PluginApplicationState;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PluginRefreshResult".
 */
export interface PluginRefreshResult {
  revision: string;
  changed: boolean;
  desired_application?: ApplicationIdentity | null;
  capability_unit?: UnitApplication | null;
  settings_revision?: number | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BoundedEffectiveConfiguration".
 */
export interface BoundedEffectiveConfiguration {
  revision: string;
  inline?: EffectiveConfiguration | null;
  fields: EffectiveField[];
  collections: EffectiveCollection[];
}
/**
 * Redacted, immutable facts read at the runtime configuration publication lock.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EffectiveConfiguration".
 */
export interface EffectiveConfiguration {
  process_bindings?: AppServerPolicy | null;
  application?: ConfigurationApplication | null;
  adopted_binding: string;
  /**
   * The source manifest the adopted context generation was resolved from.
   * Independently published units — execution policy, shared capacity and
   * the Model Catalog — may be newer; `document` and `provenance` carry
   * their values, and `application` says which revision each applied.
   */
  source_revisions: {
    [k: string]: string;
  };
  generation: RuntimeResourceRevision;
  document: RuntimeLayer;
  root_agent: AgentProfileDocument;
  model_timeout: ModelTimeoutPolicyDocument;
  tool_deadline: ToolDeadlinePolicyDocument;
  child_capacity: SubagentsDocument;
  approval_mode: ExecutionPermissionMode;
  provenance: {
    [k: string]: Origin;
  };
  resources: CapabilityInspection;
  available_tools: ToolDefinition[];
  session_model?: SessionModelConfig | null;
  effective_model: SessionModelView;
  admitted_attempt?: AdmittedConfiguration | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ConfigurationApplication".
 */
export interface ConfigurationApplication {
  /**
   * The application-scope key. A Session application carries the Session
   * identity here; a source application carries `SourceTarget::
   * application_scope`. It is an application key, never a source owner.
   */
  scope: string;
  /**
   * The authored source owners this application composes, lowest authority
   * first. The User document always participates; a Workspace-rooted capture
   * also names the exact canonical configuration directory it was taken
   * from. This is the only fact that answers which authoring surface owns a
   * configuration failure; it is never derived from `scope`.
   */
  sources: SourceTarget[];
  version: string;
  desired: ApplicationIdentity;
  units: {
    capabilities?: UnitApplication;
    execution_policy?: UnitApplication;
    instructions?: UnitApplication;
    process_bindings?: UnitApplication;
    provider?: UnitApplication;
    shared_capacity?: UnitApplication;
  };
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeLayer".
 */
export interface RuntimeLayer {
  providers?: {
    [k: string]: ProviderView;
  } | null;
  plugin_packages?: {
    [k: string]: PluginPackageLayer;
  } | null;
  hook_grants?: WorkspaceHookGrant[] | null;
  phase_budget_seconds?: {
    after_run?: string;
    before_model_request?: string;
    post_tool_use?: string;
    pre_tool_use?: string;
    session_start?: string;
    stop?: string;
    user_prompt_submit?: string;
  } | null;
  models?: {
    [k: string]: Model;
  } | null;
  app_server?: AppServerPolicy | null;
  agent_id?: AgentId | null;
  approval_mode?: ExecutionPermissionMode | null;
  agent?: AgentProfileLayer | null;
  model_timeout_policy?: TimeoutLayer | null;
  tool_deadline_policy?: ToolDeadlineLayer | null;
  mcp_startup_policy?: McpStartupPolicyLayer | null;
  /**
   * Tool environment entries. Native authoring holds the literal values
   * ([`AuthoredEnvironment`]); every projection that leaves native authority
   * holds the identities alone ([`EnvironmentIdentities`]), because a
   * literal Tool environment value is a secret on the same terms as a
   * Provider credential.
   */
  environment?: string[] | null;
  subagents?: SubagentsLayer | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ProviderView".
 */
export interface ProviderView {
  display_name?: string | null;
  hidden?: boolean;
  icon?: string | null;
  protocol: ModelProtocol;
  base_url: string;
  credential: CredentialSourceView;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentProfileLayer".
 */
export interface AgentProfileLayer {
  description?: string | null;
  model?: ModelLayer | null;
  context?: ContextLayer | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ContextLayer".
 */
export interface ContextLayer {
  time?: TimePreference | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "McpStartupPolicyLayer".
 */
export interface McpStartupPolicyLayer {
  wait_timeout_seconds?: string | null;
}
/**
 * Root Agent profile. Only the root can delegate to named Agents.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentProfileDocument".
 */
export interface AgentProfileDocument {
  context?: AgentContextDocument;
  /**
   * The bounded model-facing routing description. Empty defaults stay omitted
   * in native source projections and complete-resource serialization.
   */
  description?: string;
  /**
   * Explicit primary Agent instructions authored as TOML data.
   */
  instructions?: string;
  /**
   * Default model for new Sessions.
   */
  model?: ModelLayer | null;
  /**
   * Source-default three-mode permission object (Issue #544).
   */
  permissions?: ResourcePermissionSet | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentContextDocument".
 */
export interface AgentContextDocument {
  time?: TimePreference;
}
/**
 * The resolved native model request timeout policy.
 *
 * Seconds keep the configuration human-readable while the runtime
 * receives a typed [`ModelTimeoutPolicy`] containing only finite
 * [`std::time::Duration`] values.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelTimeoutPolicyDocument".
 */
export interface ModelTimeoutPolicyDocument {
  /**
   * Maximum time to observe the first generation progress.
   */
  response_start_timeout_seconds?: string;
  /**
   * Maximum time between generation/liveness events after generation has
   * begun.
   */
  stream_idle_timeout_seconds?: string;
}
/**
 * The current-runtime document of the tool execution-liveness deadline
 * policy (Issue #204).
 *
 * Seconds keep the configuration human-readable while the runtime
 * receives a typed
 * [`ToolExecutionDeadlinePolicy`](crate::tools::deadline::ToolExecutionDeadlinePolicy)
 * containing only finite [`std::time::Duration`] values.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolDeadlinePolicyDocument".
 */
export interface ToolDeadlinePolicyDocument {
  /**
   * The total maximum execution lifetime of one admitted foreground Tool
   * call, measured from its executor-start frontier. Progress never
   * extends it.
   */
  hard_deadline_seconds?: string | null;
  /**
   * The optional idle-liveness window: the maximum time one started
   * execution may go without meaningful executor progress evidence.
   * Omitted means no idle watchdog. The window applies only to
   * executions whose executor declares meaningful progress capability;
   * all other executions run under the hard deadline only.
   */
  idle_liveness_seconds?: string | null;
}
/**
 * The resolved native representation of the named-subagent plane.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SubagentsDocument".
 */
export interface SubagentsDocument {
  /**
   * Runtime-global child capacity resolved from User < Workspace as one object.
   * Safe-boundary configuration publication updates the registry policy only
   * when no admitted child owns it; existing child specs remain frozen.
   */
  maxConcurrent?: number;
}
/**
 * The canonical runtime/tool contract of one registered tool.
 *
 * The definition is owned by the tool plane's registry, which pairs it with
 * an executor. Execution ownership is tool-declared; permission (whether an
 * eligible invocation may start) is decided by the built-in mode matrix and
 * resource overrides, never by a per-tool never/always authoring axis.
 * Prepared slots in one batch may run concurrently; domain owners keep their
 * own synchronization.
 *
 * The `input_schema` is the original canonical JSON Schema document owned by
 * the tool. The runtime validates it at registration and never mutates it:
 * invocation metadata is added only to the compiled
 * model-facing definition.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ToolDefinition".
 */
export interface ToolDefinition {
  /**
   * Identifies a tool definition in the capability set.
   */
  id: string;
  /**
   * Stable model-facing tool name used when emitting tool calls.
   */
  name: string;
  /**
   * Human-readable description shown to the model.
   */
  description: string;
  /**
   * The original canonical JSON Schema document describing the accepted
   * tool-call arguments. Tool-owned and never mutated by the runtime.
   */
  input_schema: {
    [k: string]: unknown;
  };
  /**
   * JSON Schema of the value returned to programs. Omitted when unknown.
   * This declaration never changes the result projection or provider request.
   */
  output_schema?: {
    [k: string]: unknown;
  };
  /**
   * Who owns an invocation of this tool: the attempt (foreground) or the
   * conversation (background). Required: a missing policy is never
   * silently interpreted.
   */
  execution_policy: 'foreground_only' | 'background_only';
  /**
   * Replay policy; `Never` is the safe default.
   */
  replay_policy?: 'never' | 'idempotent';
  /**
   * Where a tool comes from.
   */
  origin:
    | {
        host: {
          namespace?: string | null;
          name: string;
        };
      }
    | 'builtin'
    | {
        mcp: {
          server_id: McpServerId;
          /**
           * Workspace origin for a workspace-authored MCP definition.
           */
          source?: string | null;
          /**
           * Frozen behavior hints from the selected tool declaration.
           */
          annotations?: McpToolAnnotations | null;
          /**
           * The Agent Plugins package that generated this registration.
           *
           * A plugin registration deliberately keeps three identities apart:
           * the plugin-qualified `server_id`, the model-visible exposed name in
           * [`ToolDefinition::name`], and the original raw server/tool names the
           * MCP peer actually routes and authorizes. This field carries the last
           * two, so no consumer ever has to parse an exposed alias.
           */
          plugin?: PluginToolOrigin | null;
        };
      }
    | {
        managed_python: {
          package: string;
        };
      };
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AdmittedConfiguration".
 */
export interface AdmittedConfiguration {
  approval_mode: ExecutionPermissionMode;
  model_timeout?: ModelTimeoutPolicyDocument | null;
  tool_deadline?: ToolDeadlinePolicyDocument | null;
  attempt: AttemptId;
  generation: RuntimeResourceRevision;
  model: SessionModelView;
  resources: CapabilityInspection;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EffectiveField".
 */
export interface EffectiveField {
  name: EffectiveFieldName;
  value?: unknown;
  reference?: EffectiveFieldRef | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "EffectiveCollection".
 */
export interface EffectiveCollection {
  field: EffectiveFieldName;
  total: number;
  kind: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CatalogRule".
 */
export interface CatalogRule {
  enabled?: boolean;
  revision: string;
  id: string;
  phase: HookPhase;
  handler: HandlerKind;
  tool_id?: ToolId | null;
  source: SourceScope;
  source_file: string;
  status: CatalogStatus;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceView".
 */
export interface SourceView {
  path: string;
  revision: string;
  authored?: {
    [k: string]: McpView;
  } | null;
  diagnostic?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "McpView".
 */
export interface McpView {
  definition: McpAuthoring;
  retained_env: string[];
  retained_headers: string[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "PythonFunction".
 */
export interface PythonFunction {
  name: string;
  description?: string | null;
  input_schema: unknown;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "McpProbeResult".
 */
export interface McpProbeResult {
  id: McpServerId;
  revision: string;
  outcome: McpProbeOutcome;
  page?: CatalogPage | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CatalogPage".
 */
export interface CatalogPage {
  capabilities: McpNegotiatedCapabilities;
  kind: CatalogKind;
  server?: McpServerDisplay | null;
  tools: CanonicalMcpTool[];
  resources: ResourceDescriptor[];
  templates: TemplateDescriptor[];
  /**
   * Continue with `tools_page`, `resources_page` or `templates_page` matching `kind`.
   */
  next?: ToolCatalogCursor | null;
}
/**
 * Capability facts captured by one successful server handshake.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "McpNegotiatedCapabilities".
 */
export interface McpNegotiatedCapabilities {
  /**
   * The server accepts ordinary MCP tool operations.
   */
  tools: boolean;
  /**
   * The server accepts the standard read-only Resource operations.
   */
  resources: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "McpServerDisplay".
 */
export interface McpServerDisplay {
  name: string;
  title?: string | null;
  icons?: McpIcon[];
}
/**
 * A canonicalized MCP tool definition at the adapter boundary.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CanonicalMcpTool".
 */
export interface CanonicalMcpTool {
  /**
   * Remote model-facing name.
   */
  name: string;
  /**
   * Remote description, normalized to a string.
   */
  description: string;
  /**
   * Display title supplied by the peer.
   */
  title?: string | null;
  /**
   * Bounded display metadata supplied by the peer.
   */
  icons?: McpIcon[];
  /**
   * Server-declared behavior hints for the selected tool.
   */
  annotations?: McpToolAnnotations | null;
  /**
   * Canonical JSON schema.
   */
  input_schema: {
    [k: string]: unknown;
  };
  /**
   * The declared schema of the tool's `structuredContent`, when it has one.
   */
  output_schema?: {
    [k: string]: unknown;
  };
  /**
   * UI resource declared by this tool on its own server.
   */
  app_uri?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ResourceDescriptor".
 */
export interface ResourceDescriptor {
  uri: string;
  name: string;
  description?: string | null;
  mime_type?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TemplateDescriptor".
 */
export interface TemplateDescriptor {
  uri_template: string;
  name: string;
  description?: string | null;
  mime_type?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceFieldPage".
 */
export interface SourceFieldPage {
  revision: string;
  field: SourceFieldName;
  kind: string;
  total: string;
  items: SourcePageItem[];
  next_offset?: number | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourcePageItem".
 */
export interface SourcePageItem {
  index: string;
  value?: unknown;
  reference?: SourceFieldRef | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceValueChunk".
 */
export interface SourceValueChunk {
  reference: SourceFieldRef;
  offset: number;
  end_offset: number;
  data_base64: string;
  next_offset?: number | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BoundedSourceSettings".
 */
export interface BoundedSourceSettings {
  target: SourceTarget;
  revision: string;
  inline?: SourceSettings | null;
  fields: SourceField[];
  collections: SourceCollection[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceSettings".
 */
export interface SourceSettings {
  builtin_agents: BuiltinAgent[];
  target: SourceTarget;
  process_policy_impacts: {
    [k: string]: ProcessPolicyImpact;
  };
  process_bindings?: AppServerPolicy | null;
  application?: ConfigurationApplication | null;
  /**
   * Native current-file approval resolution. None when prospective configuration is invalid.
   */
  prospective_approval_mode?: ExecutionPermissionMode | null;
  /**
   * Current-file analysis, separate from the published runtime. Never prepares sources.
   */
  prospective_resources?: CapabilityInspection | null;
  prospective_diagnostic?: string | null;
  /**
   * Exact CAS token for a currently absent resource identity.
   */
  absent_resource_revision: string;
  resource_revisions: {
    [k: string]: string;
  };
  /**
   * Read-only native source resolution; never a Session adopted binding.
   */
  resolved?: RuntimeLayer | null;
  /**
   * The catalog a Session created in this Workspace binds, exactly as its
   * `session/models` then serves it. Absent for the User target. Clients
   * select pre-Session models only from here, never from `resolved`.
   */
  session_models?: SessionModelsView | null;
  provenance: {
    [k: string]: Origin;
  };
  user: SourceView2;
  workspace?: SourceView2 | null;
  /**
   * The latest automatic repair observation of the User source in this
   * process. Absent when the finite ledger retains none — never needed,
   * withdrawn, or forgotten — which never proves the source valid; the
   * views' diagnostics report that.
   */
  user_repair?: ConfigRepairReceipt | null;
  /**
   * The latest automatic repair observation of the target Workspace source.
   */
  workspace_repair?: ConfigRepairReceipt | null;
  /**
   * The native repair-ledger sequence `user_repair` and `workspace_repair`
   * are current at, read with them under one lock. It orders this read
   * against the `sequence` of each `configuration/sourceRepairChanged`
   * for the same source: the higher one is the newer observation.
   */
  repair_sequence: string;
  user_resource_root: string;
  global_guidance?: SourceView3 | null;
  workspace_guidance?: SourceView3 | null;
  workspace_resource_root?: string | null;
  runtime_root: string;
  user_mcp: SourceView;
  workspace_mcp?: SourceView | null;
  agents: AgentSourceView[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BuiltinAgent".
 */
export interface BuiltinAgent {
  name: SubagentName;
  profile: NamedAgentProfileDocument;
}
/**
 * The safe public catalog view served to Runtime Clients.
 *
 * A client selects a model and a Model Profile from this view; it never
 * reads `rustx.toml` itself and never sees a credential, an adapter, or a
 * provider HTTP client.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelCatalogView".
 */
export interface ModelCatalogView {
  /**
   * Every selectable model in deterministic reference order.
   */
  models?: CatalogModelView[];
}
/**
 * One selectable model of the public catalog view.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CatalogModelView".
 */
export interface CatalogModelView {
  /**
   * A fully qualified `provider/model` catalog reference.
   */
  model: string;
  /**
   * The model interaction protocol an adapter must speak.
   */
  protocol: 'openai_chat_completions' | 'openai_responses' | 'anthropic_messages';
  /**
   * The model context window in tokens.
   */
  contextWindow: number;
  /**
   * The configured maximum output tokens.
   */
  maxOutputTokens: number;
  declaredCapabilities: ModelCapabilities2;
  effectiveCapabilities: ModelCapabilities3;
  /**
   * The declared Model Profiles in deterministic order.
   */
  profiles?: ModelProfileView[];
  /**
   * The profile selected when an invocation does not choose one.
   */
  defaultProfile?: ModelProfileId | null;
  /**
   * Optional complete Profile order, lowest declared reasoning strength first.
   */
  reasoningProfileOrder?: ModelProfileId[] | null;
  /**
   * The redacted client-facing description of a credential source.
   *
   * This is safe to place in Runtime Client results: it carries the source
   * *kind* and, for an environment reference, the variable *name*. It never
   * carries a credential value.
   */
  credentialSource:
    | {
        type: 'literal';
      }
    | {
        /**
         * The environment variable name (never its value).
         */
        variable: string;
        type: 'environment';
      };
}
/**
 * The capabilities the catalog claims.
 */
export interface ModelCapabilities2 {
  /**
   * Request-only limits declared by this provider/model binding.
   */
  imageBudget?: ImageRequestBudget | null;
  /**
   * The accepted input modalities.
   */
  inputModalities: Modality[];
  /**
   * The produced output modalities.
   */
  outputModalities: Modality[];
  /**
   * Native API-enforced JSON Schema output for this model, endpoint and protocol.
   * An omitted claim is conservative; ordinary text requests never opt in implicitly.
   */
  jsonSchemaOutput?: boolean;
}
/**
 * The capabilities the runtime can actually deliver today.
 */
export interface ModelCapabilities3 {
  /**
   * Request-only limits declared by this provider/model binding.
   */
  imageBudget?: ImageRequestBudget | null;
  /**
   * The accepted input modalities.
   */
  inputModalities: Modality[];
  /**
   * The produced output modalities.
   */
  outputModalities: Modality[];
  /**
   * Native API-enforced JSON Schema output for this model, endpoint and protocol.
   * An omitted claim is conservative; ordinary text requests never opt in implicitly.
   */
  jsonSchemaOutput?: boolean;
}
/**
 * One selectable Model Profile of the public catalog view.
 *
 * The profile's provider request parameters are provider-owned wire
 * configuration a client never needs to select a profile; the runtime
 * semantics it carries are exposed.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelProfileView".
 */
export interface ModelProfileView {
  /**
   * The identity of one Model Profile declared by a model.
   *
   * The runtime assigns no meaning to the name: `fast`, `precise`, `creative`,
   * `thinking-32k`, and `deep` are all just names whose behaviour is exactly
   * the profile's output default and
   * `request_params`.
   */
  id: string;
  /**
   * The profile's default output budget, when it declares one.
   */
  maxOutputTokens?: number | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceView2".
 */
export interface SourceView2 {
  path: string;
  revision: string;
  authored?: RuntimeLayer | null;
  diagnostic?: string | null;
}
/**
 * Bounded, redacted native fact about one automatic repair of one source.
 *
 * It describes authored bytes only: it never claims that any configuration
 * was prepared, applied or adopted.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ConfigRepairReceipt".
 */
export interface ConfigRepairReceipt {
  /**
   * Opaque identity of this repair occurrence within its App Server
   * authority: one committed (or possibly committed) publication, or one
   * unresolved episode. Rereading or redelivering the receipt keeps it;
   * another commit gets another, even of identical bytes and changes.
   */
  id: string;
  target: SourceTarget;
  status: ConfigRepairStatus;
  /**
   * The exact source revision the repair was planned from.
   */
  before_revision: string;
  /**
   * The committed revision, or the revision observed after an uncertain
   * publication. Absent when nothing was published.
   */
  after_revision?: string | null;
  /**
   * Every eligible change, including those beyond `changes`.
   */
  changed_count: number;
  changes: ConfigRepairChange[];
  /**
   * Whether `changes` omits entries beyond [`MAX_RECEIPT_CHANGES`].
   */
  truncated: boolean;
  /**
   * Whether an exact private copy of the original bytes exists.
   */
  backup_available: boolean;
  /**
   * Why the source is unresolved or uncertain; never source excerpts.
   */
  diagnostic?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceView3".
 */
export interface SourceView3 {
  path: string;
  revision: string;
  authored?: string | null;
  diagnostic?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentSourceView".
 */
export interface AgentSourceView {
  scope: SourceScope;
  name: SubagentName;
  source: SourceView4;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceView4".
 */
export interface SourceView4 {
  path: string;
  revision: string;
  authored?: NamedAgentProfileDocument | null;
  diagnostic?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceField".
 */
export interface SourceField {
  name: SourceFieldName;
  value?: unknown;
  reference?: SourceFieldRef | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SourceCollection".
 */
export interface SourceCollection {
  field: SourceFieldName;
  total: number;
  kind: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowDocumentChunk".
 */
export interface WorkflowDocumentChunk {
  offset: number;
  data: string;
  next_offset?: number | null;
}
/**
 * The Workflow files physically owned by one source scope.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowLibrary".
 */
export interface WorkflowLibrary {
  target: SourceTarget;
  /**
   * The canonical directory owning this scope's Workflow files.
   */
  directory: string;
  /**
   * The CAS token of an absent file: the expected revision of a create or
   * copy destination.
   */
  absent_revision: string;
  /**
   * Files in deterministic byte order of their basenames.
   */
  files: WorkflowFileSummary[];
  /**
   * A directory-level failure; `files` is then empty, never partial.
   */
  diagnostic?: WorkflowDiagnostic | null;
}
/**
 * One file physically owned by the listed scope.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowFileSummary".
 */
export interface WorkflowFileSummary {
  /**
   * The file's basename, lossily decoded for presentation.
   */
  file_name: string;
  /**
   * The native identity; absent when the filename is not a Workflow id.
   */
  id?: WorkflowId | null;
  /**
   * The location relative to the scope's owning directory, e.g.
   * `.agents/workflows/<id>.yaml`.
   */
  relative_path: string;
  /**
   * Exact byte revision, the CAS token of edits, copies and deletion.
   */
  revision: string;
  byte_length: string;
  /**
   * Last modification in milliseconds since the Unix epoch, when known.
   */
  modified_ms?: number | null;
  /**
   * The bounded authored description of a parseable document.
   */
  description?: string | null;
  /**
   * How people see a parseable document, its description bounded.
   */
  display?: WorkflowDisplay | null;
  /**
   * Root-block node count of a parseable document.
   */
  nodes?: number | null;
  exposure?: ToolExposure | null;
  /**
   * Why this file is not a valid Workflow program.
   */
  diagnostic?: WorkflowDiagnostic | null;
  /**
   * Informational: a Workspace file whose id also names a User (Global)
   * file, which it shadows in this Workspace. Edits never redirect.
   */
  shadows_global: boolean;
}
/**
 * One bounded native diagnostic of a Workflow file or candidate.
 *
 * `path` is the native authored field path (`block.nodes.<id>.…`, `$` for the
 * document) so a client can select the owning block, node and field. Reasons
 * and corrections are static native text; `detail` is the bounded compiler
 * rejection. Parser messages, unknown field names and authored values are
 * never copied here.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowDiagnostic".
 */
export interface WorkflowDiagnostic {
  path: string;
  category: string;
  reason: string;
  correction?: string | null;
  detail?: string | null;
  line?: number | null;
  column?: number | null;
}
/**
 * The complete authorized source of one exact Workflow file.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowSource".
 */
export interface WorkflowSource {
  target: SourceTarget;
  id: WorkflowId;
  path: string;
  relative_path: string;
  /**
   * The exact byte revision; the absent revision when the file is missing.
   */
  revision: string;
  present: boolean;
  modified_ms?: number | null;
  /**
   * The parsed native definition. Absent for a missing, unparseable or
   * browser-unrepresentable file, whose bytes stay untouched on disk.
   */
  document?: WorkflowDocumentRef | null;
  /**
   * The first structural (parse or compile) or representability failure.
   */
  diagnostic?: WorkflowDiagnostic | null;
  vocabulary: WorkflowVocabulary;
}
/**
 * The native names an author can choose from in this scope: discovered
 * named Agent profiles and the builtin Tools a Tool node can select.
 * Choices, never admission: the native check decides.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowVocabulary".
 */
export interface WorkflowVocabulary {
  resources?: WorkflowAgentChoices | null;
  agent_nodes: WorkflowAgentInspection[];
  profiles: SubagentName[];
  builtin_tools: WorkflowToolChoice[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowAgentChoices".
 */
export interface WorkflowAgentChoices {
  main?: ToolSelectionDocument | null;
  agents: {
    [k: string]: ToolSelectionDocument;
  };
  sources: ToolSourceId[];
  skills: string[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowAgentInspection".
 */
export interface WorkflowAgentInspection {
  address: WorkflowNodeAddress;
  profile: SubagentName;
  inspection?: AgentInspection | null;
  /**
   * Entry into this Agent is authorized separately from its own Tools.
   */
  permissions?: ResourcePermissionSet | null;
  permission_origin?: PermissionOrigin | null;
}
/**
 * One builtin Tool an author can choose for a Tool node: its name and the
 * tool-owned description and argument schema an authoring form is built from.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowToolChoice".
 */
export interface WorkflowToolChoice {
  name: string;
  description: string;
  title?: string | null;
  icons?: McpIcon[];
  input_schema: unknown;
  /**
   * The fixed result a node of this Tool commits.
   */
  result:
    | {
        schema: unknown;
        type: 'json';
      }
    | {
        type: 'text';
      };
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowToolCatalog".
 */
export interface WorkflowToolCatalog {
  sources: WorkflowToolSource[];
  next?: WorkflowToolCatalogCursor | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowToolSource".
 */
export interface WorkflowToolSource {
  source_id: string;
  kind: WorkflowToolSourceKind;
  scope: SourceScope;
  state: WorkflowToolSourceState;
  server?: McpServerDisplay | null;
  capabilities?: McpNegotiatedCapabilities | null;
  tools: WorkflowToolChoice[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowCheckReportChunk".
 */
export interface WorkflowCheckReportChunk {
  offset: number;
  data: string;
  next_offset?: number | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowAnalysisReport".
 */
export interface WorkflowAnalysisReport {
  target: SourceTarget;
  id: WorkflowId;
  /**
   * Identity of complete canonical candidate bytes, including presentation.
   */
  candidate_revision: string;
  /**
   * Opaque browser edit generation; independent of file and connection identity.
   */
  generation: string;
  query?: WorkflowAnalysisQuery | null;
  analysis: WorkflowCandidateAnalysis;
  presentation: WorkflowPresentationDiagnostic[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowCandidateAnalysis".
 */
export interface WorkflowCandidateAnalysis {
  outputs: WorkflowOutputDeclaration[];
  references: WorkflowReferenceChoice[];
  selected?: WorkflowReferenceChoice | null;
  /**
   * Lexical proof failure or invalid consumer; never an execution verdict.
   */
  diagnostic?: string | null;
  incomplete: boolean;
  truncated: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowOutputDeclaration".
 */
export interface WorkflowOutputDeclaration {
  producer: WorkflowNodeAddress;
  /**
   * None means an invalid/incomplete output contract, never an empty schema.
   */
  schema?: {
    [k: string]: unknown;
  } | null;
  diagnostic?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowReferenceChoice".
 */
export interface WorkflowReferenceChoice {
  /**
   * `args`/`result` have no executable producer address.
   */
  producer?: WorkflowNodeAddress | null;
  path: string[];
  schema?: {
    [k: string]: unknown;
  } | null;
  availability: WorkflowReferenceAvailability;
  compatibility: WorkflowReferenceCompatibility;
  diagnostic?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowPresentationDiagnostic".
 */
export interface WorkflowPresentationDiagnostic {
  path: string;
  category: string;
  reason: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BoundedSessionApplication".
 */
export interface BoundedSessionApplication {
  scope: string;
  sources: SourceTarget[];
  version: string;
  inline?: ConfigurationApplication | null;
  reference?: SessionApplicationRef | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionApplicationChunk".
 */
export interface SessionApplicationChunk {
  reference: SessionApplicationRef;
  offset: number;
  end_offset: number;
  data_base64: string;
  next_offset?: number | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionSettingsChunk".
 */
export interface SessionSettingsChunk {
  reference: SessionSettingsRef;
  offset: number;
  end_offset: number;
  data_base64: string;
  next_offset?: number | null;
}
/**
 * Bounded delivery of the Session catalog's immutable settings read cut.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BoundedSessionSettings".
 */
export interface BoundedSessionSettings {
  revision: string;
  cwd: string;
  authored?: SessionSettingsAuthored | null;
  inline?: SessionPersistentState | null;
  reference?: SessionSettingsRef | null;
}
/**
 * Presence of the persisted Session-owned source fields at the shared revision.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionSettingsAuthored".
 */
export interface SessionSettingsAuthored {
  session_config: boolean;
  session_resources: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Failure".
 */
export interface Failure {
  jsonrpc: JsonRpcVersion;
  id?: AppServerRequestId | null;
  error: RpcError;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RpcError".
 */
export interface RpcError {
  code: number;
  message: string;
  data?: ErrorData | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "OutputDelta".
 */
export interface OutputDelta {
  processId: string;
  sequence: string;
  stream: OutputStream;
  deltaBase64: string;
  capReached: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "Changed46".
 */
export interface Changed46 {
  watchId: string;
  changedPaths: string[];
  resyncRequired: boolean;
  retired: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HostToolCall".
 */
export interface HostToolCall {
  threadId: ConversationId;
  turnId: AttemptId;
  callId: ToolCallId;
  namespace?: string | null;
  tool: string;
  arguments: unknown;
  /**
   * Address of this particular recipient for chunked results.
   */
  uploadScope?: HostUploadScope | null;
}
/**
 * Address supplied to a single recipient of an item/tool/call request.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HostUploadScope".
 */
export interface HostUploadScope {
  /**
   * Incarnation of the callback broker.
   */
  callbackIncarnation: string;
  /**
   * Incarnation of the receiving Host connection.
   */
  connectionIncarnation: string;
  /**
   * Incarnation of the Host's subscription to the conversation.
   */
  subscriptionIncarnation: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ServerRequestResolved".
 */
export interface ServerRequestResolved {
  requestId: AppServerRequestId;
  threadId: ConversationId;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ClientSuccess".
 */
export interface ClientSuccess {
  jsonrpc: JsonRpcVersion;
  id: AppServerRequestId;
  result: unknown;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ClientError".
 */
export interface ClientError {
  jsonrpc: JsonRpcVersion;
  id: AppServerRequestId;
  error: ClientRpcError;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ClientRpcError".
 */
export interface ClientRpcError {
  code: number;
  message: string;
  data?: unknown;
}
/**
 * Complete authored source, with the executable fields at their native YAML
 * locations. Files without `editor` have deterministic derived presentation.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowFileDocument".
 */
export interface WorkflowFileDocument {
  /**
   * The model-facing description of the workflow Tool.
   */
  description: string;
  /**
   * Trusted finite total foreground lifetime, including descendant waits.
   */
  timeout_seconds?: string;
  /**
   * Source-default three-mode permission object for this workflow Tool.
   */
  permissions?: ResourcePermissionSet | null;
  block: WorkflowBlock;
  /**
   * How an Agent may call this workflow. Omission permits direct calls.
   */
  exposure?: ToolExposure | null;
  editor?: WorkflowEditorMetadata | null;
}
/**
 * The root lexical execution scope.
 */
export interface WorkflowBlock {
  /**
   * The workflow input JSON Schema.
   */
  input?: {
    [k: string]: unknown;
  };
  /**
   * Stable node definitions keyed by explicit node id.
   */
  nodes: {
    [k: string]: WorkflowNodeDefinition;
  };
  /**
   * Ordinary sequential control-flow edges.
   */
  edges?: WorkflowEdgeDefinition[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowListFilter".
 */
export interface WorkflowListFilter {
  /**
   * Empty selects a primitive item; otherwise literal object field names.
   */
  path: string[];
  operator: WorkflowListOperator;
  value: WorkflowValue;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowListSort".
 */
export interface WorkflowListSort {
  path: string[];
  order: WorkflowSortOrder;
}
/**
 * A classifier's stable exit, display label and variable-aware topic.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowClassifierClass".
 */
export interface WorkflowClassifierClass {
  id: string;
  label: string;
  description: WorkflowValue[];
}
/**
 * As Dify's retry on failure: a failed or timed-out Model or Tool call is
 * made again, up to `max_retries` more times, `interval_seconds` after the
 * previous one ended.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowRetry".
 */
export interface WorkflowRetry {
  max_retries: number;
  interval_seconds: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowAggregateGroup".
 */
export interface WorkflowAggregateGroup {
  name: string;
  output_type?: WorkflowVarType | null;
  variables: string[][];
}
/**
 * One prompt message of a Model node. The first message is the system
 * prompt and every later one a user or assistant turn. Its content is fixed
 * text (string literals) and explicit references, rendered in order: a
 * string value as itself, any other value as its JSON text.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowModelMessage".
 */
export interface WorkflowModelMessage {
  role: WorkflowModelRole;
  content?: WorkflowValue[];
}
/**
 * A Loop variable: Dify's `label`, `var_type` and constant or variable value.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowLoopVariable".
 */
export interface WorkflowLoopVariable {
  label: string;
  var_type: WorkflowVarType;
  /**
   * Closed, explicitly tagged value syntax; no evaluation of expression strings.
   */
  value:
    | {
        path: string[];
        type: 'reference';
      }
    | {
        value: unknown;
        type: 'literal';
      }
    | {
        fields: {
          [k: string]: WorkflowValue;
        };
        type: 'object';
      }
    | {
        items: WorkflowValue[];
        type: 'array';
      }
    | {
        parts: WorkflowValue[];
        type: 'template';
      };
}
/**
 * A fixed graph: the root, or a Loop or Iteration body. A body declares no
 * input or output: as in Dify, it reads the variables of the nodes around
 * it, its container's variables and its own nodes.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowBlock".
 */
export interface WorkflowBlock1 {
  /**
   * The workflow input JSON Schema.
   */
  input?: {
    [k: string]: unknown;
  };
  /**
   * Stable node definitions keyed by explicit node id.
   */
  nodes: {
    [k: string]: WorkflowNodeDefinition;
  };
  /**
   * Ordinary sequential control-flow edges.
   */
  edges?: WorkflowEdgeDefinition[];
}
/**
 * One explicit edge in the workflow graph.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowEdgeDefinition".
 */
export interface WorkflowEdgeDefinition {
  /**
   * Source node id.
   */
  from: string;
  /**
   * Destination node id.
   */
  to: string;
  /**
   * The Branch case, Agent route or fail port. Ordinary nodes omit it.
   */
  port?: WorkflowPort | null;
}
/**
 * One write of a Variable Assigner.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowAssignment".
 */
export interface WorkflowAssignment {
  /**
   * The written Loop variable: `[loop, label]`.
   */
  variable: string[];
  operation: WorkflowWriteMode;
  /**
   * The operand; `clear`, `remove_first` and `remove_last` take none.
   */
  value?: WorkflowValue | null;
}
/**
 * One button the person may press, and the exit it takes.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowReviewAction".
 */
export interface WorkflowReviewAction {
  id: string;
  title: string;
}
/**
 * One exit an Agent may choose, as Dify's Agent output route. The child
 * sees every route's ID and description when it picks one.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowAgentRoute".
 */
export interface WorkflowAgentRoute {
  id: string;
  description: string;
}
/**
 * A stable exit identity and its condition. The first matching case wins.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowBranchCase".
 */
export interface WorkflowBranchCase {
  id: string;
  condition: WorkflowPredicate;
}
/**
 * As Dify's End output variable: a result field and the variable it reads.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowReturnOutput".
 */
export interface WorkflowReturnOutput {
  variable: string;
  value_selector: string[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowEditorMetadata".
 */
export interface WorkflowEditorMetadata {
  display?: WorkflowDisplay | null;
  nodes?: WorkflowNodePresentation[];
  notes?: WorkflowNote[];
  orders?: WorkflowFieldOrder[];
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowNodePresentation".
 */
export interface WorkflowNodePresentation {
  address: WorkflowNodeAddress;
  title?: string | null;
  description?: string | null;
  position?: WorkflowPosition | null;
  /**
   * Authored Loop container geometry, never measured DOM state.
   */
  dimensions?: WorkflowDimensions | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowPosition".
 */
export interface WorkflowPosition {
  x: number;
  y: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowDimensions".
 */
export interface WorkflowDimensions {
  width: number;
  height: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowNote".
 */
export interface WorkflowNote {
  id: string;
  block: WorkflowBlockStep[];
  /**
   * As Dify, the note's Lexical editor state serialized as JSON.
   */
  text: string;
  theme: WorkflowNoteTheme;
  position: WorkflowPosition;
  dimensions: WorkflowDimensions;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowFieldOrder".
 */
export interface WorkflowFieldOrder {
  target: WorkflowOrderTarget;
  fields: string[];
}
/**
 * Heavy inspection detail for one exact record identity.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceDetail".
 */
export interface TraceDetail {
  /**
   * Historical projection content, distinct from committed execution messages.
   */
  projected_messages: TraceRequestMessage[];
  /**
   * Echoes the requested identity so a late reply can be fenced.
   */
  id: string;
  kind: TraceKind;
  request?: TraceRequestDetail | null;
  tool?: TraceToolDetail | null;
  /**
   * Canonical messages in native order (an adoption can contain a batch).
   */
  messages: TraceMessageDetail[];
  truncated: boolean;
}
/**
 * One reconstructed provider-neutral request item.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceRequestMessage".
 */
export interface TraceRequestMessage {
  compaction_summary?: boolean;
  input_unavailable?: boolean;
  /**
   * Present only for one actual frozen request; projection detail has its own coordinate.
   */
  request_occurrence?: RequestMessageOccurrence | null;
  provenance: TraceInputProvenance;
  provenance_source?: TraceFieldSource | null;
  role: TraceMessageRole;
  /**
   * Canonical Ledger identity; absent for Derived and request-only input.
   */
  message_id?: MessageId | null;
  /**
   * User provenance or the request-local Derived transformation label.
   */
  source?: string | null;
  blocks: TraceContentBlock[];
  truncated: boolean;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RequestMessageOccurrence".
 */
export interface RequestMessageOccurrence {
  request_id: RequestId;
  item_index: number;
}
/**
 * Immutable source scope, distinct from a projected occurrence.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CanonicalMessageRef".
 */
export interface CanonicalMessageRef {
  conversation_id: ConversationId;
  message_id: MessageId;
  /**
   * Integrity of the complete immutable body, independent of semantic request hashing.
   */
  content_digest: string;
}
/**
 * Scoped immutable projection provenance, used when a summary consumes an earlier summary.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CheckpointSourceRef".
 */
export interface CheckpointSourceRef {
  conversation_id: ConversationId;
  checkpoint_id: CheckpointId;
  content_digest: string;
}
/**
 * Bounded structured data with an explicit completeness statement.
 *
 * The value stays real JSON rather than a rendered string, so the browser
 * can present it with a structured reader instead of a preformatted dump.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceJson".
 */
export interface TraceJson {
  value: unknown;
  truncated: boolean;
}
/**
 * The exact historical request, reconstructed from frozen native authority.
 *
 * Every value comes from this request's own immutable Request Snapshot and
 * the historical Conversation Surface revision it froze. Current model
 * configuration, the current tool catalog and the current system prompt are
 * never consulted, so a request reopened after the Session was reconfigured
 * still shows what was actually sent.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceRequestDetail".
 */
export interface TraceRequestDetail {
  /**
   * Frozen physical/request coordinates and provider correlation labels.
   */
  tool_associations: ActualRequestToolAssociation[];
  tool_associations_truncated: boolean;
  provider_id?: ProviderId | null;
  max_retries?: number | null;
  retry_delay_ms?: string | null;
  /**
   * Typed historical context, never the current domain projection.
   */
  contributions: TraceContributionMetadata[];
  hook_context: HookContextRecord[];
  request_id: RequestId;
  attempt_id: AttemptId;
  step_id: TurnId;
  retry_number: number;
  assistant_message_id: MessageId;
  model: string;
  protocol: string;
  max_output_tokens: number;
  context_window_tokens: string;
  profile?: string | null;
  /**
   * Allowlisted provider-neutral sampling options; see the options
   * allowlist for exactly which keys may appear.
   */
  options: TraceRequestOption[];
  /**
   * How many configured request parameters were outside the allowlist.
   * Their names are not disclosed; the count keeps the omission visible.
   */
  omitted_option_count: number;
  input_header: TraceInputHeader;
  effective_system_prompt: TraceText;
  predecessor: TraceRequestPredecessor;
  /**
   * Absent for no predecessor or unavailable content; empty is a real value.
   */
  previous_system_prompt?: TraceText | null;
  /**
   * The reconstructed provider-neutral request context, in wire order.
   */
  messages: TraceRequestMessage[];
  messages_truncated: boolean;
  /**
   * The exact historical Tool definitions this request carried.
   */
  tools: TraceToolDefinition[];
  tools_truncated: boolean;
  usage?: ModelUsage | null;
  failure?: TraceRequestFailure | null;
  generation?: TraceGeneration | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ActualRequestToolAssociation".
 */
export interface ActualRequestToolAssociation {
  call: ActualRequestCallCoordinate;
  result: RequestMessageOccurrence;
  source: CanonicalCallSource;
  /**
   * Absent only when both occurrences are covered by native continuation
   * and no correlation field is transmitted in this actual request.
   */
  wire_id?: string | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ActualRequestCallCoordinate".
 */
export interface ActualRequestCallCoordinate {
  message: RequestMessageOccurrence;
  block: number;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "CanonicalCallSource".
 */
export interface CanonicalCallSource {
  assistant: CanonicalMessageRef;
  block: ContentBlockIndex;
}
/**
 * The exact producer and typed data accepted for one historical request.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceContributionMetadata".
 */
export interface TraceContributionMetadata {
  message_id: MessageId;
  producer: ContextContributorIdentity;
  metadata: ContextKind;
  presentation?: TraceContributionPresentation | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HookContextRecord".
 */
export interface HookContextRecord {
  run_id: string;
  rendered_bytes: number;
  tokens: string;
  reason: HookContextReason;
}
/**
 * One allowlisted provider-neutral request option.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceRequestOption".
 */
export interface TraceRequestOption {
  name: string;
  value: TraceJson;
}
/**
 * Frozen structured output and continuation scope for this request.
 */
export interface TraceInputHeader {
  response_schema?: TraceResponseSchema | null;
  continuation?: TraceInputContinuation | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceResponseSchema".
 */
export interface TraceResponseSchema {
  name: string;
  schema: unknown;
  max_output_bytes: number;
  strategy: StructuredOutputStrategy;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceInputContinuation".
 */
export interface TraceInputContinuation {
  source_request_id?: RequestId | null;
}
/**
 * The historical model-facing Tool definition of one request.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceToolDefinition".
 */
export interface TraceToolDefinition {
  tool_id: ToolId;
  name: string;
  description: TraceText;
  input_schema: TraceJson;
}
/**
 * The terminal failure of one actual request.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceRequestFailure".
 */
export interface TraceRequestFailure {
  kind: ModelErrorKind;
  message: TraceText;
}
/**
 * Heavy Tool inspection detail.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceToolDetail".
 */
export interface TraceToolDetail {
  call_id: ToolCallId;
  tool_id: ToolId;
  name?: string | null;
  lifecycle: TraceToolLifecycle;
  /**
   * Exact structured arguments from the canonical `ToolCall` proposal.
   */
  arguments?: TraceJson | null;
  /**
   * Program source identified by a native Tool contract, when there is one.
   */
  source?: TraceToolSource | null;
  /**
   * The historical definition this call's own request carried.
   */
  definition?: TraceToolDefinition | null;
  result?: TraceToolResult | null;
}
/**
 * Program source carried by an argument field of a native Tool contract.
 *
 * This exists only where a rustX native Tool identity states unambiguously
 * that one named argument is a program. It is never inferred from a value's
 * shape, a filename, or a file extension.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceToolSource".
 */
export interface TraceToolSource {
  /**
   * The argument field the native contract identifies as program source.
   */
  field: string;
  text: TraceText;
  /**
   * Highlighting language, present only when the native contract fixes
   * it. A tool whose contract does not fix a language leaves this absent
   * rather than guessing from the source.
   */
  language?: string | null;
}
/**
 * The canonical execution result of one Tool call.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceToolResult".
 */
export interface TraceToolResult {
  outcome: TraceToolOutcome;
  /**
   * Typed status detail: the error, denial reason, or cancellation reason.
   */
  detail?: TraceText | null;
  blocks: TraceContentBlock[];
  blocks_truncated: boolean;
  duration_ms: string;
  exit_code?: number | null;
  attachments: TraceArtifact[];
  /**
   * Tool-owned output truncation recorded by the execution itself.
   */
  truncation?: TraceToolTruncation | null;
  /**
   * Runtime-owned managed-output continuation metadata, when present.
   */
  managed_output?: TraceManagedOutput | null;
}
/**
 * Tool-recorded output truncation, distinct from Trace's own bounds.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceToolTruncation".
 */
export interface TraceToolTruncation {
  truncated: boolean;
  original_bytes?: string | null;
}
/**
 * Managed textual-output continuation metadata.
 *
 * The recorded locator is an inspectable execution fact. It is presentation
 * data only and confers no filesystem, execution, or recovery authority.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceManagedOutput".
 */
export interface TraceManagedOutput {
  /**
   * Whether capture retained complete output at settlement. Later temporary
   * cleanup does not change this fact or reconstruct full output from preview.
   */
  complete: boolean;
  /**
   * Whether capture allocated an output file; current OS retention is not probed.
   */
  available: boolean;
  /**
   * Exact native locator, when output storage owns one.
   */
  locator?: string | null;
  /**
   * The bounded advisory output-storage diagnostic, when one was recorded.
   */
  diagnostic?: TraceText | null;
}
/**
 * One canonical accepted message, projected for inspection.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceMessageDetail".
 */
export interface TraceMessageDetail {
  message_id: MessageId;
  role: TraceMessageRole;
  source?: string | null;
  blocks: TraceContentBlock[];
  truncated: boolean;
}
/**
 * The external view of the Agent Status opportunity set.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AgentStatusOpportunityView".
 */
export interface AgentStatusOpportunityView1 {
  /**
   * The `FreshInbound` opportunity that produced this status, when one is
   * present. Future delivery opportunities can be added alongside it
   * without making this member structurally mandatory.
   */
  fresh_inbound?: FreshInboundOpportunityView | null;
  /**
   * The complete settled tool batch that made this existing primary step
   * eligible, when present.
   */
  post_tool_batch?: PostToolBatchOpportunityView | null;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceInputHeader".
 */
export interface TraceInputHeader1 {
  response_schema?: TraceResponseSchema | null;
  continuation?: TraceInputContinuation | null;
}
/**
 * A selected non-Request record's finite inspection evidence, never a complete body.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceInspectionHead".
 */
export interface TraceInspectionHead {
  id: string;
  kind: TraceKind;
  record: TraceRecord;
  content: TraceInspectionContent;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HookRunIdentity".
 */
export interface HookRunIdentity {
  ledger_position?: string | null;
  run_id: string;
  phase: HookPhase;
  scoped_rule_id: string;
  tool_call_id?: ToolCallId | null;
}
/**
 * An operation-owned page; continuation is an exclusive Journal coordinate.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceInspectionCompactionCalls".
 */
export interface TraceInspectionCompactionCalls {
  domain: string;
  total: string;
  items: TraceInspectionCompactionCall[];
  next_offset?: string | null;
}
/**
 * A Call's exact native causality; physical requests have their own page.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceInspectionCompactionCall".
 */
export interface TraceInspectionCompactionCall {
  call_id: AuxiliaryCallId;
  started_sequence: string;
  settled_sequence?: string | null;
  outcome?: AuxiliaryCallOutcome | null;
  preceding_call?: AuxiliaryCallRef | null;
  previous_summary?: SummaryGenerationRef | null;
  strategy?: StructuredOutputStrategy | null;
  requests_domain: string;
  request_count: string;
}
/**
 * Exact settled Call preceding another Call in a Compaction operation.
 * This names audit causality even when the Call failed or never dispatched.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "AuxiliaryCallRef".
 */
export interface AuxiliaryCallRef {
  conversation_id: ConversationId;
  call_id: AuxiliaryCallId;
  through_journal: string;
}
/**
 * A bounded prefix of the selected original adoption, Assistant or Compaction's canonical rows.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceInspectionMessages".
 */
export interface TraceInspectionMessages {
  domain: string;
  total: string;
  items: TraceInspectionMessage[];
  next_offset?: number | null;
}
/**
 * Original C identity, finite presentation and authoritative per-field/per-block read evidence.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceInspectionMessage".
 */
export interface TraceInspectionMessage {
  locator: CanonicalContentLocator;
  identity?: MessageId | null;
  preview?: TracePreview | null;
  source?: UserSource | null;
  ordinary_input: boolean;
  context_kind?: TraceContextKind | null;
  attachments: TraceArtifact[];
  fields: TraceFieldSource[];
  collections: CollectionFrontier[];
}
/**
 * Bounded System Prompt presentation for one actual request.
 *
 * The complete prompt is deliberately absent: a page of 32 requests would
 * otherwise carry 32 complete system prompts. The exact historical value
 * stays in [`TraceRequestDetail::effective_system_prompt`].
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TraceSystemPromptPresentation".
 */
export interface TraceSystemPromptPresentation1 {
  state: TraceSystemPromptState;
  /**
   * One-line preview of the prompt this request introduced. Absent for
   * `Unchanged`, where the preceding request's row already carries it.
   * A present but empty preview records an empty historical prompt.
   */
  preview?: TracePreview | null;
}
/**
 * Finite metadata for one original model name at its native request owner.
 * The original model JSON remains readable from the enclosing domain/item/path[].
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientModelName".
 */
export interface RuntimeClientModelName {
  request_id?: RequestId | null;
  request_id_source?: JournalFieldRef | null;
  source_sequence?: string | null;
  encoded_bytes: number;
  value?: string | null;
}
/**
 * One pending interaction projected to the root Runtime Client.
 *
 * The request remains the originating conversation's immutable request. The
 * routed address and source only make that request understandable and
 * answerable at the shared human-facing surface.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RoutedInteraction".
 */
export interface RoutedInteraction {
  interaction: InteractionRef3;
  /**
   * Presentation metadata for the root interaction surface.
   *
   * This is projection data only. It grants no authority to the root router,
   * and it is never copied into either conversation's canonical history.
   */
  source:
    | {
        type: 'primary';
      }
    | {
        /**
         * Identifies one finite activation owned by an Agent, or one finite
         * Workflow child execution.
         *
         * Repeated native Agent activations have distinct `SubagentId`s while
         * retaining the same durable `AgentId`. This is not an OS pid: process
         * identity or PID reuse can never establish durable ownership or proof
         * of physical settlement.
         */
        subagent_id: string;
        /**
         * The child conversation that owns the interaction.
         */
        child_conversation_id: string;
        /**
         * The canonical typed name of one admitted subagent definition.
         *
         * The keyspace is deliberately narrow: lowercase ASCII letters, digits,
         * `-`, and `_`, starting with a letter. A name is the model-facing routing
         * token, the durable ownership identity, and the Runtime Client projection
         * identity, so an ambiguous or shell-shaped spelling is rejected at the
         * configuration boundary rather than normalized later.
         */
        agent_name: string;
        type: 'subagent';
      };
  request: InteractionRequest1;
}
/**
 * The root-facing address of a conversation-local interaction.
 *
 * `InteractionId` is allocated inside one conversation/attempt domain and is
 * intentionally not globally unique. The pair is the only identity that
 * crosses a Runtime Client or parent/child routing boundary.
 */
export interface InteractionRef3 {
  /**
   * The conversation-owned semantic interaction domain.
   */
  conversation_id: string;
  /**
   * The interaction identity allocated by that conversation's coordinator.
   */
  interaction_id: string;
}
/**
 * One live interaction request projected to a Runtime Client.
 */
export interface InteractionRequest1 {
  /**
   * Identifies one process-owned native human interaction.
   *
   * Interaction identities are derived from the conversation runtime's
   * non-reused [`AttemptId`] domain plus an ordinal owned by the
   * interaction coordinator.  They are deliberately not allocated from
   * a process-local counter alone: a response retained by a client from a
   * crashed process can therefore never name a different interaction in a
   * restarted runtime.
   */
  id: string;
  /**
   * The conversation that owns the interaction.
   */
  conversation_id: string;
  /**
   * One truthful native interaction owner. Scheduled work has no model turn.
   */
  execution:
    | {
        attempt_id: AttemptId;
        turn: number;
        type: 'attempt';
      }
    | {
        run: WorkflowRunId;
        type: 'scheduled';
      };
  /**
   * The bounded interaction facts.
   */
  kind:
    | {
        review: ReviewSpecification;
        subject_digest: string;
        type: 'review';
      }
    | {
        /**
         * Caller correlation for one native invocation. Capability source is
         * independently represented by [`ToolOrigin`].
         */
        invocation_id:
          | {
              call_id: ToolCallId;
              caller: 'agent';
            }
          | {
              node: WorkflowNodeInstance;
              /**
               * Which call of the visit: 0, then one more per retry, so each call
               * is its own invocation with its own approval and events.
               */
              retry?: number;
              caller: 'workflow';
            }
          | {
              attempt_id: AttemptId;
              parent: ToolCallOccurrenceRef;
              child_sequence: number;
              caller: 'programmatic';
            };
        /**
         * Identifies a tool definition in the capability set.
         */
        tool_id: string;
        /**
         * The safe model-facing tool name.
         */
        tool_name: string;
        /**
         * The registry-resolved tool origin.
         */
        origin:
          | {
              host: {
                namespace?: string | null;
                name: string;
              };
            }
          | 'builtin'
          | {
              mcp: {
                server_id: McpServerId;
                /**
                 * Workspace origin for a workspace-authored MCP definition.
                 */
                source?: string | null;
                /**
                 * Frozen behavior hints from the selected tool declaration.
                 */
                annotations?: McpToolAnnotations | null;
                /**
                 * The Agent Plugins package that generated this registration.
                 *
                 * A plugin registration deliberately keeps three identities apart:
                 * the plugin-qualified `server_id`, the model-visible exposed name in
                 * [`ToolDefinition::name`], and the original raw server/tool names the
                 * MCP peer actually routes and authorizes. This field carries the last
                 * two, so no consumer ever has to parse an exposed alias.
                 */
                plugin?: PluginToolOrigin | null;
              };
            }
          | {
              managed_python: {
                package: string;
              };
            };
        /**
         * The resolved execution ownership of one canonical invocation.
         *
         * The runtime resolves ownership before dispatch from the tool's declared
         * policy or the native Bash background argument.
         */
        mode: 'foreground' | 'background';
        /**
         * The runtime-wide execution-permission mode.
         *
         * Modes are built into Rust and are not extensible through TOML presets.
         * Changing mode never changes Tool Registry membership, model-facing names,
         * tool Schema, MCP discovery, or capability selection.
         */
        approval_mode: 'plan' | 'automatic' | 'full_access';
        elevation_reason?: string | null;
        /**
         * Execution target's working directory, when applicable.
         */
        cwd?: string | null;
        /**
         * The already validated business arguments.  This is descriptive
         * data only; it is never accepted back as replacement input.
         */
        arguments: {
          [k: string]: unknown;
        };
        /**
         * The native policy's bounded explanation for asking.
         */
        reason: string;
        type: 'approval';
      }
    | {
        invocation_id: ToolInvocationId;
        requester: InteractionRequester1;
        questionnaire: QuestionnaireSpecification2;
        type: 'questionnaire';
      };
}
/**
 * The complete immutable questionnaire shown to a client.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "QuestionnaireSpecification".
 */
export interface QuestionnaireSpecification3 {
  /**
   * Nonempty set of related blocking questions.
   */
  questions: QuestionSpecification[];
}
/**
 * The canonical, provider-independent identity of whoever asked the human.
 *
 * These are the registry-resolved facts of the tool invocation that reached
 * the interaction boundary — never a display string, never an rmcp value, and
 * never something a Runtime Client infers from the prompt text. The same
 * immutable value flows through the live request, the Event Journal subject,
 * the Runtime Client projection, and the TUI, so an MCP-originated prompt can
 * always name the server that asked:
 *
 * ```text
 * ToolOrigin::Mcp { server_id: "github" } + tool_name "create_issue"
 *     -> "Requested by MCP server: github / Tool: create_issue"
 * ToolOrigin::Builtin + tool_name "ask_user_question"
 *     -> the native wording, never labelled as MCP
 * ```
 *
 * It is deliberately orthogonal to
 * `InteractionSource` (`rustx::runtime::interaction::InteractionSource`):
 * *where* an interaction came from (primary or subagent) and *who* requested
 * it (native tool or MCP server) are two independent facts and are never
 * collapsed into one field.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "InteractionRequester".
 */
export interface InteractionRequester2 {
  /**
   * Identifies a tool definition in the capability set.
   */
  tool_id: string;
  /**
   * The safe model-facing tool name.
   */
  tool_name: string;
  /**
   * The registry-resolved tool origin, which carries MCP server identity.
   */
  origin:
    | {
        host: {
          namespace?: string | null;
          name: string;
        };
      }
    | 'builtin'
    | {
        mcp: {
          server_id: McpServerId;
          /**
           * Workspace origin for a workspace-authored MCP definition.
           */
          source?: string | null;
          /**
           * Frozen behavior hints from the selected tool declaration.
           */
          annotations?: McpToolAnnotations | null;
          /**
           * The Agent Plugins package that generated this registration.
           *
           * A plugin registration deliberately keeps three identities apart:
           * the plugin-qualified `server_id`, the model-visible exposed name in
           * [`ToolDefinition::name`], and the original raw server/tool names the
           * MCP peer actually routes and authorizes. This field carries the last
           * two, so no consumer ever has to parse an exposed alias.
           */
          plugin?: PluginToolOrigin | null;
        };
      }
    | {
        managed_python: {
          package: string;
        };
      };
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HostToolResponse".
 */
export interface HostToolResponse {
  success: boolean;
  contentItems: HostToolContent[];
}
/**
 * The original native filesystem root, independent of the viewing lineage.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SessionFileScope".
 */
export interface SessionFileScope1 {
  /**
   * Original Conversation. Copies retain this identity verbatim.
   */
  conversation_id: string;
  /**
   * Device/inode identity of the authorized root, encoded losslessly.
   */
  device: string;
  /**
   * Root inode; never silently rebound after root replacement.
   */
  inode: string;
}
/**
 * A token measurement of a model input, with explicit provenance.
 *
 * This is a Layer 0 value contract. The Context Engine owns the accounting
 * behavior that decides when a measurement is valid, but the measurement
 * itself is shared by runtime events, context projections, and the Runtime
 * Client read model.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "TokenMeasurement".
 */
export interface TokenMeasurement1 {
  /**
   * The measured or estimated input token count.
   */
  input_tokens: string;
  /**
   * How the measurement was obtained.
   */
  source: 'provider_reported' | 'provider_anchored' | 'estimated';
}
/**
 * Finite execution provenance. A deferred original identity remains available
 * through the source-owned response metadata domain at its immutable cut.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ObservedResponseOrigin".
 */
export interface ObservedResponseOrigin1 {
  conversation_id: ConversationId;
  attempt_id?: AttemptId | null;
  attempt_id_source?: AttemptIdentitySource | null;
  closing_message_id?: MessageId | null;
}
/**
 * The semantic capability set of a model, an adapter/protocol, or the
 * runtime.
 *
 * Modalities are structured sets rather than one boolean per modality, so
 * adding a modality never reshapes the contract. The client-visible
 * capability is always an [`intersection`](ModelCapabilities::intersect) of
 * the model claim, the adapter/protocol capability, and the current runtime
 * capability — a raw catalog claim is never advertised.
 * Tool calls are supported by every model and are not a configurable capability.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "ModelCapabilities".
 */
export interface ModelCapabilities4 {
  /**
   * Request-only limits declared by this provider/model binding.
   */
  imageBudget?: ImageRequestBudget | null;
  /**
   * The accepted input modalities.
   */
  inputModalities: Modality[];
  /**
   * The produced output modalities.
   */
  outputModalities: Modality[];
  /**
   * Native API-enforced JSON Schema output for this model, endpoint and protocol.
   * An omitted claim is conservative; ordinary text requests never opt in implicitly.
   */
  jsonSchemaOutput?: boolean;
}
/**
 * The latest live-activity projection of one subagent child.
 *
 * Owned and advanced by the child; the parent registry stores the newest
 * revision it has seen. Strictly increasing `revision` per applied
 * transition makes stale or reordered deliveries detectable and droppable.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SubagentObservation".
 */
export interface SubagentObservation1 {
  /**
   * The child-owned projection revision; strictly increasing per applied
   * transition.
   */
  revision: string;
  /**
   * Exact child-owned current Attempt; absent before start and after settlement.
   */
  attempt_id?: AttemptId | null;
  /**
   * What the child is observably doing right now.
   */
  activity:
    | {
        type: 'awaiting_activity';
      }
    | {
        /**
         * Identifies one actual provider-neutral model request.
         *
         * A request identity is distinct from an attempt, turn, retry ordinal,
         * and Event Journal sequence. Primary requests derive the `request:`
         * namespace from immutable [`RequestIdentity`](crate::model::snapshot::RequestIdentity).
         * Auxiliary requests allocate the separate `req_` `UUIDv7` namespace with
         * [`RequestId::generate_auxiliary`]. Each physical retry is a distinct
         * request. Identity alone grants no execution permission.
         */
        request_id: string;
        /**
         * The retry ordinal of THIS request: 0 for a first attempt, `n`
         * for the request the nth scheduled retry armed.
         */
        retry: number;
        type: 'model';
      }
    | {
        /**
         * The scheduled retry ordinal.
         */
        retry: number;
        type: 'retrying_model';
      }
    | {
        active: number;
        representative?: SubagentToolRepresentative | null;
        type: 'tool_group';
      }
    | {
        type: 'compacting';
      }
    | {
        /**
         * What the child waits on.
         */
        on:
          | {
              type: 'review';
            }
          | {
              /**
               * The tool awaiting approval.
               */
              tool_id?: ToolId | null;
              type: 'approval';
            }
          | {
              type: 'questionnaire';
            };
        type: 'waiting';
      };
  /**
   * When the latest applied transition was folded (child-side clock).
   */
  last_activity_at?: string | null;
  counters: SubagentActivityCounters;
}
/**
 * Cumulative activity counters of one child, kept across activity changes
 * so a consumer can observe throughput without folding every transition.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "SubagentActivityCounters".
 */
export interface SubagentActivityCounters1 {
  /**
   * Model requests started.
   */
  model_requests: number;
  /**
   * Model retry schedules observed (cumulative count).
   */
  model_retries: number;
  /**
   * Tool executions finished (completed plus failed).
   */
  tool_executions: number;
}
/**
 * One live-published requested interaction audit projection.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientTranscriptInteractionRequested".
 */
export interface RuntimeClientTranscriptInteractionRequested1 {
  /**
   * Identifies one durable runtime event.
   */
  event_id: string;
  /**
   * Event timestamp.
   */
  timestamp: string;
  /**
   * Owning Attempt; absent for native Scheduled work.
   */
  attempt_id?: AttemptId | null;
  /**
   * Owning turn; absent for native Scheduled work.
   */
  turn_id?: TurnId | null;
  /**
   * Identifies one process-owned native human interaction.
   *
   * Interaction identities are derived from the conversation runtime's
   * non-reused [`AttemptId`] domain plus an ordinal owned by the
   * interaction coordinator.  They are deliberately not allocated from
   * a process-local counter alone: a response retained by a client from a
   * crashed process can therefore never name a different interaction in a
   * restarted runtime.
   */
  interaction_id: string;
  /**
   * Bounded durable subject.
   */
  subject:
    | {
        review: ReviewSpecification;
        type: 'review';
      }
    | {
        /**
         * Caller correlation for one native invocation. Capability source is
         * independently represented by [`ToolOrigin`].
         */
        invocation_id:
          | {
              call_id: ToolCallId;
              caller: 'agent';
            }
          | {
              node: WorkflowNodeInstance;
              /**
               * Which call of the visit: 0, then one more per retry, so each call
               * is its own invocation with its own approval and events.
               */
              retry?: number;
              caller: 'workflow';
            }
          | {
              attempt_id: AttemptId;
              parent: ToolCallOccurrenceRef;
              child_sequence: number;
              caller: 'programmatic';
            };
        /**
         * Identifies a tool definition in the capability set.
         */
        tool_id: string;
        /**
         * The model-facing tool name.
         */
        tool_name: string;
        /**
         * The digest of the canonical model-issued arguments.
         */
        arguments_digest: string;
        /**
         * The bounded policy explanation shown to the client.
         */
        reason: string;
        type: 'approval';
      }
    | {
        invocation_id: ToolInvocationId;
        requester: InteractionRequester;
        questionnaire: QuestionnaireSpecification1;
        type: 'questionnaire';
      };
}
/**
 * One live-published settled interaction audit projection.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientTranscriptInteractionSettled".
 */
export interface RuntimeClientTranscriptInteractionSettled1 {
  /**
   * Identifies one durable runtime event.
   */
  event_id: string;
  /**
   * Event timestamp.
   */
  timestamp: string;
  /**
   * Owning Attempt; absent for native Scheduled work.
   */
  attempt_id?: AttemptId | null;
  /**
   * Owning turn; absent for native Scheduled work.
   */
  turn_id?: TurnId | null;
  /**
   * Identifies one process-owned native human interaction.
   *
   * Interaction identities are derived from the conversation runtime's
   * non-reused [`AttemptId`] domain plus an ordinal owned by the
   * interaction coordinator.  They are deliberately not allocated from
   * a process-local counter alone: a response retained by a client from a
   * crashed process can therefore never name a different interaction in a
   * restarted runtime.
   */
  interaction_id: string;
  /**
   * Bounded durable settlement.
   */
  settlement:
    | {
        response: ReviewResponse;
        type: 'reviewed';
      }
    | {
        kind: ToolDeadlineKind;
        type: 'deadline_expired';
      }
    | {
        type: 'approved';
      }
    | {
        /**
         * The bounded client-facing denial reason.
         */
        reason: string;
        type: 'denied';
      }
    | {
        submission: QuestionnaireSubmission1;
        type: 'questionnaire_submitted';
      }
    | {
        type: 'questionnaire_declined';
      }
    | {
        /**
         * Why an operation was cancelled.
         */
        reason:
          | 'user_requested'
          | 'runtime_shutdown'
          | 'parent_cancelled'
          | 'subagent_execution_deadline_exceeded';
        type: 'cancelled';
      };
}
/**
 * One live-published Session configuration change projection.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientTranscriptConfigurationApplied".
 */
export interface RuntimeClientTranscriptConfigurationApplied1 {
  /**
   * Identifies one durable runtime event.
   */
  event_id: string;
  /**
   * Event timestamp.
   */
  timestamp: string;
  change: ConfigurationChange2;
  instructions: ContentRef1;
  catalog: ContentRef2;
}
/**
 * Finite proposal metadata; exact provider identifiers and arguments can be deferred.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "RuntimeClientToolCall".
 */
export interface RuntimeClientToolCall2 {
  id?: ToolCallId | null;
  tool_id?: ToolId | null;
  name: string;
  arguments?: unknown;
  metadata_ref?: ContentRef | null;
}
/**
 * The identity one upload candidate belongs to. The Server callback
 * incarnation, original request identifier, and tool call identity are the
 * correlation; the Host subscription incarnation and upload identifier bind
 * the candidate to one eligible participant.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "HostUploadCandidate".
 */
export interface HostUploadCandidate5 {
  /**
   * The Server callback incarnation that issued the original request.
   */
  callbackIncarnation: string;
  /**
   * Integer request IDs use the JavaScript safe-integer range at admission.
   */
  requestId: string | number;
  /**
   * The conversation the tool call belongs to.
   */
  threadId: string;
  /**
   * Identifies one attempt to execute an agent manifest.
   */
  turnId: string;
  /**
   * Provider/model-issued opaque correlation string, scoped to a request/publication.
   * Not a rustX global identity: canonical ownership uses `ToolCallOccurrenceRef`.
   */
  callId: string;
  /**
   * The callback connection incarnation the request was delivered on.
   */
  connectionIncarnation: string;
  /**
   * The selected subscription the request was delivered to.
   */
  subscriptionIncarnation: string;
  /**
   * The upload identifier, unique per candidate.
   */
  uploadId: string;
}
/**
 * One offline check of one exact candidate document.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowCheckReport".
 */
export interface WorkflowCheckReport {
  /**
   * The file revision a `replace` with this candidate commits: the native
   * identity of its canonical serialization, so a client recognizes its
   * own normalized commit on reread. Absent when the file cannot hold it.
   */
  revision?: string | null;
  structure: WorkflowStructure;
  profiles?: SubagentName[] | null;
  agent_nodes: WorkflowAgentInspection[];
  dependencies: WorkflowDependencies;
  /**
   * The redacted static explanation, when requested of a valid candidate.
   */
  explanation?: WorkflowInspection2 | null;
  /**
   * Retained orphaned presentation references; executable validity is separate.
   */
  presentation?: WorkflowPresentationDiagnostic[];
}
/**
 * Static program facts. Literals and task text are deliberately not exported.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowInspection2".
 */
export interface WorkflowInspection2 {
  identity: WorkflowToolIdentity;
  stage: string;
  /**
   * Origin of the compile and execution limits reported in caps.
   */
  policy_source: string;
  input_schema: unknown;
  output_schema: unknown;
  configured_timeout_seconds: string;
  conservative_steps: number;
  conservative_agent_runs: number;
  conservative_model_calls: number;
  conservative_retained_bytes: number;
  caps: {
    [k: string]: number;
  };
  blocks: {
    [k: string]: BlockInspection;
  };
  tools: ExactToolSelector[];
  profiles: SubagentName[];
}
/**
 * Runtime-owned identity, independent of model `ToolCall` text.
 * Retained with the canonical outer result, not with an execution owner.
 *
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "WorkflowToolIdentity".
 */
export interface WorkflowToolIdentity {
  workflow_id: WorkflowId;
  program_digest: string;
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "BlockInspection".
 */
export interface BlockInspection {
  entry: string;
  input_schema: unknown;
  output_schema: unknown;
  nodes: {
    [k: string]: NodeInspection;
  };
}
/**
 * This interface was referenced by `ProtocolTypes`'s JSON-Schema
 * via the `definition` "NodeInspection".
 */
export interface NodeInspection {
  kind: string;
  edges: [unknown, unknown][];
  bindings: {
    [k: string]: unknown;
  };
  profile?: SubagentName | null;
  /**
   * Selector identities only; provider parameters may contain secrets.
   */
  model?: ModelPolicyInspection | null;
  selector?: ExactToolSelector | null;
  output_schema?: unknown;
  result_kind?: string | null;
  loop_count?: number | null;
}
