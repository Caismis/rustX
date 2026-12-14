(now, seed) => {
    "use strict";
    const NativeDate = Date;
    const construct = Reflect.construct;
    const format = Function.prototype.call.bind(NativeDate.prototype.toString);
    function DateAtClock(...args) {
        if (!new.target) return format(new NativeDate(now()));
        return construct(NativeDate, args.length ? args : [now()], new.target);
    }
    DateAtClock.prototype = NativeDate.prototype;
    Object.defineProperties(DateAtClock, {
        name: { value: "Date" },
        length: { value: 7 },
        parse: { value: NativeDate.parse },
        UTC: { value: NativeDate.UTC },
        now: { value: now }
    });
    DateAtClock.prototype.constructor = DateAtClock;
    globalThis.Date = DateAtClock;
    const timeOrigin = now();
    globalThis.performance = Object.freeze({ timeOrigin, now: () => now() - timeOrigin });
    delete globalThis.WeakRef;
    delete globalThis.FinalizationRegistry;
    // Mulberry32. Capture imul before user code can replace it.
    const imul = Math.imul;
    Math.random = () => {
        seed = (seed + 0x6D2B79F5) | 0;
        let t = imul(seed ^ (seed >>> 15), 1 | seed);
        t ^= t + imul(t ^ (t >>> 7), 61 | t);
        return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
}
