import { deliveryHead } from "../../../protocol/app-server/delivery-observation.ts";
import type {
  CanonicalContentLocator,
  CheckpointReadCut,
  RuntimeClientDeliveryHead,
  RuntimeClientDeliveryItem,
  RuntimeClientTranscriptCursor,
  RuntimeClientTranscriptItem,
  RuntimeClientTranscriptPage,
  SessionFileReference,
} from "../protocol/app-server.ts";

/** One committed delivery and its stable native address. */
export interface DeliveryRecord {
  locator: CanonicalContentLocator;
  conversationId:string;
  /** Its position in that result's ordered `deliveries`. */
  index: number;
  /** Total deliveries of that result, for an `i/n` identity. */
  count: number | string;
  file?: SessionFileReference;
  metadata?:{item:RuntimeClientDeliveryItem;cut:CheckpointReadCut};
}

/**
 * A native location: an absolute path in the **server's** filesystem
 * namespace and the verified leaf's device/inode. It is never a client path
 * by itself; only a demonstrably shared filesystem may interpret it locally.
 */
export interface DeliveryLocation {
  file: SessionFileReference;
  path: string;
  device: string;
  inode: string;
}

/** One bounded page of committed deliveries, newest result first. */
export interface DeliveryPage {
  records: DeliveryRecord[];
  /** The exclusive cursor for the next older transcript page. */
  next?: RuntimeClientTranscriptCursor;
  cut?:CheckpointReadCut;
  collections?:{head:RuntimeClientDeliveryHead;cut:CheckpointReadCut}[];
}

/**
 * The deliveries of one transcript page.
 *
 * Newest committed result first, and within one result its canonical order.
 * Non-success results contribute nothing, even if a field is present.
 */
export function pageDeliveries(page: RuntimeClientTranscriptPage,conversationId:string): DeliveryPage {
  const result: DeliveryPage = { records: [] };
  for (const entry of [...(page.entries ?? [])].reverse()) {
    appendTranscriptDeliveries(result, entry.item, conversationId);
  }
  if (page.next_cursor != null) result.next = page.next_cursor;
  return result;
}

export function appendTranscriptDeliveries(page: DeliveryPage, item: RuntimeClientTranscriptItem, conversationId: string): void {
  if (item.type === "workflow_delivery") {
    if (item.head.domain !== `workflow.journal:${item.sequence}.deliveries`) throw new Error('Workflow delivery owner changed.');
    appendDeliveryHead(page, item.head, conversationId);
    return;
  }
  if (item.type !== "message") return;
  const message = item.message;
  if (message.role !== "tool" || message.result.status.type !== "success") return;
  const files = message.result.deliveries ?? [];
  files.forEach((file, index) => {
    page.records.push({ conversationId, locator: { type: "by_message_id", message_id: message.id }, index, count: files.length, file });
  });
}

export function appendDeliveryHead(page: DeliveryPage, source: RuntimeClientDeliveryHead, conversationId: string): void {
  const cut = page.cut;
  const head = deliveryHead(source, cut);
  for (const item of head.items) {
    page.records.push({
      conversationId, locator: item.locator, index: item.index, count: head.total,
      file: item.file ?? undefined, metadata: item.file || !cut ? undefined : { item, cut },
    });
  }
  if (cut && head.next_offset != null) {
    const collections = page.collections ??= [];
    if (!collections.some(row => row.head.domain === head.domain)) collections.push({ head, cut });
  }
}

export function deliveryIdentity(record: DeliveryRecord): string {
  if (record.locator.type === "by_workflow_delivery") {
    return `Workflow ${record.locator.sequence}#${BigInt(record.index) + 1n}/${record.count}`;
  }
  const original=record.locator.type==="by_message_id"?record.locator.message_id:`L${record.locator.position}`;
  const id=original.length>12?`…${original.slice(-12)}`:original;
  return `${id}#${BigInt(record.index) + 1n}/${record.count}`;
}

/** The display file type: the extension, or the inert MIME classification. */
export function deliveryType(file: SessionFileReference): string {
  const dot = file.name.lastIndexOf(".");
  return dot > 0 && dot < file.name.length - 1
    ? file.name.slice(dot + 1).toUpperCase()
    : file.mime_type;
}
