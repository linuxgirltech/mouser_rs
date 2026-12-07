// Logs WebHID traffic between a page and its devices: bytes only.
//
// Paste into DevTools on the configurator before connecting the device.
//   kcMark('label')   before each click
//   kcDump()          download the log
//
// Lines:  <unix time> <pid> <kind> <report id> <bytes>
//   TX    sendReport            output report, page -> device
//   RX    inputreport event     input report, device -> page
//   FSET  sendFeatureReport     feature report, page -> device
//   FREQ  receiveFeatureReport  asked for (the device answers in FGET)
//   FGET  receiveFeatureReport  answer, as the DataView came back (Chrome
//                               puts the report ID first for numbered reports)
//   ERR   a call above rejected
//   OPEN / MARK                 device opened / your label
//
// Trailing zeros fold into `…(+N zero)`. Report 1 from a boot-mouse
// collection is counted, not logged; it's pointer motion.

(() => {
  if (window.__kcLog) return `already hooked, ${window.__kcLog.length} lines`;

  const log = (window.__kcLog = []);
  let motion = 0;
  const proto = HIDDevice.prototype;

  const now = () => (Date.now() / 1000).toFixed(3);
  const h2 = (n) => n.toString(16).padStart(2, '0');
  const pid = (dev) => (dev ? dev.productId.toString(16).padStart(4, '0') : '----');

  // Copy: callers may reuse their buffer after the call returns.
  const bytes = (d) =>
    d instanceof ArrayBuffer
      ? new Uint8Array(d).slice()
      : new Uint8Array(d.buffer, d.byteOffset, d.byteLength).slice();

  const fold = (u8) => {
    let end = u8.length;
    while (end > 0 && u8[end - 1] === 0) end--;
    const body = Array.from(u8.subarray(0, end), h2).join(' ');
    const zeros = u8.length - end;
    return zeros ? `${body}${body ? ' ' : ''}…(+${zeros} zero)` : body;
  };

  const line = (dev, kind, rest) => log.push(`${now()} ${pid(dev)} ${kind} ${rest}`);
  const report = (dev, kind, id, u8) => line(dev, kind, `${h2(id)} ${fold(u8)}`);
  const onError = (dev, what, id) => (e) => line(dev, 'ERR', `${what} ${h2(id)} ${e.message}`);

  const isBootMouse = (dev) =>
    dev.collections.some((c) => c.usagePage === 0x01 && c.usage === 0x02);

  const seen = new WeakSet();
  const listen = (dev) => {
    if (seen.has(dev)) return;
    seen.add(dev);
    const mouse = isBootMouse(dev);
    dev.addEventListener('inputreport', (e) => {
      if (mouse && e.reportId === 0x01) return void motion++;
      report(dev, 'RX', e.reportId, bytes(e.data));
    });
  };

  const sendReport = proto.sendReport;
  proto.sendReport = function (id, data) {
    report(this, 'TX', id, bytes(data));
    const p = sendReport.call(this, id, data);
    p.catch(onError(this, 'TX', id));
    return p;
  };

  const sendFeatureReport = proto.sendFeatureReport;
  proto.sendFeatureReport = function (id, data) {
    report(this, 'FSET', id, bytes(data));
    const p = sendFeatureReport.call(this, id, data);
    p.catch(onError(this, 'FSET', id));
    return p;
  };

  const receiveFeatureReport = proto.receiveFeatureReport;
  proto.receiveFeatureReport = async function (id) {
    line(this, 'FREQ', h2(id));
    try {
      const dv = await receiveFeatureReport.call(this, id);
      report(this, 'FGET', id, bytes(dv));
      return dv;
    } catch (e) {
      onError(this, 'FGET', id)(e);
      throw e;
    }
  };

  const open = proto.open;
  proto.open = async function () {
    const r = await open.call(this);
    listen(this);
    const pages = this.collections.map((c) => c.usagePage.toString(16)).join(',');
    line(this, 'OPEN', `"${this.productName}" pages ${pages}`);
    return r;
  };

  // Devices the page reopened before the paste.
  navigator.hid.getDevices().then((ds) => ds.filter((d) => d.opened).forEach(listen));

  window.kcMark = (label) => {
    line(null, 'MARK', label);
    return `marked ${log.length}: ${label}`;
  };

  window.kcDump = () => {
    const text = [...log, `# ${motion} pointer-motion reports not logged`, ''].join('\n');
    const a = document.createElement('a');
    a.href = URL.createObjectURL(new Blob([text], { type: 'text/plain' }));
    a.download = `keychron-capture-${new Date().toISOString().replace(/[:.]/g, '-')}.txt`;
    a.click();
    // Revoking in the same tick can cancel the download.
    setTimeout(() => URL.revokeObjectURL(a.href), 1000);
    return `${log.length} lines saved`;
  };

  return 'hooked: TX RX FSET FREQ FGET';
})();
