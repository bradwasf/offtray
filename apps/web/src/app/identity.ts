import { API_PREFIX } from '@offtray/contracts';

/**
 * Product identity, read from project.config.json at build time (see
 * vite.config.ts). Every place the UI names itself uses these constants.
 */
export const PRODUCT_NAME: string = __APP_NAME__;
export const PRODUCT_VERSION: string = __APP_VERSION__;

/** The API version this UI speaks, e.g. `v1`, taken from the contract's route prefix. */
export const CLIENT_API_VERSION = API_PREFIX.split('/').filter(Boolean).at(-1) ?? 'v1';

/** The binary owners run in headless mode. */
export const SERVER_BINARY = `${PRODUCT_NAME.toLowerCase()}-server`;
