import { parentPort, workerData } from 'node:worker_threads';

import { dataWaitsForPerson } from './console-autostart.js';

parentPort.postMessage(dataWaitsForPerson(workerData));
