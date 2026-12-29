import { parentPort, workerData } from 'node:worker_threads';

import { dataFormatNotices } from './format-notices.js';
import { inspectLocalStores } from './local-stores.js';

// Only the console owns this worker. Its parent controls refresh timing.
const recordCache = new Map();
parentPort.on('message', () => {
  try {
    const read = dataFormatNotices(workerData, { inspect: dir => inspectLocalStores(dir, { recordCache }) });
    parentPort.postMessage(read());
  } catch {
    parentPort.postMessage(null);
  }
});
