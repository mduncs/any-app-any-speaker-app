// Production requests always cross the native bridge. Browser previews need an
// explicitly injected test adapter; there is no daemon URL or token in the DOM.
export class ApiClient {
  constructor(bridge = window.__TAURI__?.core?.invoke ?? window.__TEST_INVOKE__) {
    this.bridge = bridge;
  }
  async state() { return this.request('state'); }
  async openTailscaleDownload() {
    if (!this.bridge) throw new Error("Open tailscale.com/download/windows in your browser to get Tailscale.");
    return this.bridge('open_tailscale_download');
  }
  async request(action, body) {
    if (!this.bridge) throw new Error("Open the tray app to connect to the sound service.");
    return this.bridge('api_request', {action, body: body ?? null});
  }
  async start() {
    if (!this.bridge) throw new Error("Open the tray app to restart the sound service.");
    return this.bridge('start_daemon');
  }
  // V13: makes one of this PC's outputs the default for every role, as Sound settings does.
  // Tests inject a bridge that only records the request.
  async setDefaultOutput(id) {
    if (!this.bridge) throw new Error("Open the tray app to change this PC's output.");
    return this.bridge('set_default_output', {id});
  }
  // V17: whether the tray opens at login, and the switch that changes it. Tests inject a bridge that records.
  async loginItem() { return this.bridge ? this.bridge('login_item_status') : false; }
  async setOpenAtLogin(on) {
    if (!this.bridge) throw new Error("Open the tray app to change Startup.");
    return this.bridge('set_open_at_login', {on});
  }
  async serviceStatus() {
    return this.bridge ? this.bridge('service_status') : {running: false, failure: null};
  }
  async startupFailure() {
    return this.bridge ? this.bridge('startup_failure') : null;
  }
  async open(view) {
    if (window.__TAURI__) return this.bridge('open_view', {view});
    location.hash = new URLSearchParams({view, theme: document.documentElement.dataset.theme});
  }
}
