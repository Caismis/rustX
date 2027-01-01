import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export const nativeBinary = process.env.RUSTX_BINARY ?? fileURLToPath(new URL('../../../target/debug/rustx', import.meta.url));
export const nativeHelper = (name: string) => resolve(dirname(nativeBinary), name);
