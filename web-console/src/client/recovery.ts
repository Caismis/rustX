/** One outstanding recovery per owner. Only a successful handoff resets the delay. */
export class RecoveryBackoff {
  private timer?: ReturnType<typeof setTimeout>;
  private delay = 0;

  get active() { return this.delay !== 0; }

  schedule(recover: () => void) {
    this.cancel();
    this.delay = Math.min(30_000, this.delay ? this.delay * 2 : 1000);
    this.timer = setTimeout(recover, this.delay);
  }

  cancel() { clearTimeout(this.timer); }
  reset() { this.cancel(); this.delay = 0; }
}
