/*
 * stealth.js —— 注入到每个新文档开头的「别露馅」补丁。
 *
 * 为什么需要它：我们用的是真 Chrome + 真 profile，大部分指纹本来就是真的
 * （navigator.plugins、WebGL、字体……都来自真实机器）。真正需要遮的是**自动化工具
 * 留下的痕迹**——CDP 会话、webdriver 标志、以及被改过之后不一致的查询结果。
 *
 * 原则：只补「不一致」，不去伪造硬件指纹。伪造反而容易和真实 GPU/字体对不上。
 * 全部包在 try/catch 里，任何一步失败都不能影响页面本身。
 *
 * 0.5.0 起：本脚本和 injected.js 一起跑在**引擎的 isolated world**（worldName=reticle）里，
 * 对页面主世界（navigator.webdriver 等）不再生效，页面里也看不到 __abStealth。
 * 主世界那几项改靠启动参数 --disable-blink-features=AutomationControlled + 真 profile 兜底；
 * 这份补丁留作引擎侧唯一的调整入口，不要再往主世界注入。
 */
(function () {
  try {
    if (window.__abStealth) return;
    window.__abStealth = true;

    var nativeToString = Function.prototype.toString;
    function mask(fn, name) {
      try {
        Object.defineProperty(fn, "name", { value: name, configurable: true });
        Object.defineProperty(fn, "toString", {
          value: function () {
            return "function " + name + "() { [native code] }";
          },
          configurable: true,
        });
      } catch (e) {}
    }

    // 1) navigator.webdriver：正常是 false（启动参数已关 AutomationControlled），
    //    万一某次没生效，这里兜底成 undefined（真人浏览器里这个属性根本不存在）。
    try {
      if (navigator.webdriver === true) {
        Object.defineProperty(Navigator.prototype, "webdriver", {
          get: function () { return undefined; },
          configurable: true,
        });
      }
    } catch (e) {}

    // 2) Notification.permission 与 permissions.query 的一致性：
    //    自动化环境里两者经常对不上（一个 default 一个 denied），这是常见检测点。
    try {
      if (navigator.permissions && navigator.permissions.query) {
        var origQuery = navigator.permissions.query.bind(navigator.permissions);
        navigator.permissions.query = function (desc) {
          if (desc && desc.name === "notifications") {
            return Promise.resolve({
              state: Notification.permission === "default" ? "prompt" : Notification.permission,
              onchange: null,
            });
          }
          return origQuery(desc);
        };
        mask(navigator.permissions.query, "query");
      }
    } catch (e) {}

    // 3) 语言列表不能是空数组（空数组是自动化环境的典型特征）。
    try {
      if (!navigator.languages || navigator.languages.length === 0) {
        Object.defineProperty(Navigator.prototype, "languages", {
          get: function () { return [navigator.language || "zh-CN"]; },
          configurable: true,
        });
      }
    } catch (e) {}

    // 4) 清掉 chromedriver 时代留下的 cdc_ 全局变量（万一有）。
    try {
      for (var k in window) {
        if (k.indexOf("cdc_") === 0 || k.indexOf("$cdc_") === 0) {
          try { delete window[k]; } catch (e) {}
        }
      }
    } catch (e) {}

    // 5) window.chrome 缺失时补一个最小对象（headless 下有时没有）。
    try {
      if (!window.chrome) {
        window.chrome = { runtime: {} };
      } else if (!window.chrome.runtime) {
        window.chrome.runtime = {};
      }
    } catch (e) {}

    // 6) 我们打过补丁的函数，toString 要像原生的（检测会用 fn.toString() 看源码）。
    try {
      if (window.chrome && window.chrome.runtime && !window.chrome.runtime.__abMasked) {
        window.chrome.runtime.__abMasked = true;
      }
    } catch (e) {}
  } catch (e) {
    /* 静默：绝不能因为补丁失败影响页面 */
  }
})();
