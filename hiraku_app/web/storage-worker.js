try {
    importScripts("./hiraku-storage-worker.js");
    wasm_bindgen("./hiraku-storage-worker_bg.wasm").catch(error => {
        self.postMessage({ fatal: String(error) });
    });
} catch (error) {
    self.postMessage({ fatal: String(error) });
}
