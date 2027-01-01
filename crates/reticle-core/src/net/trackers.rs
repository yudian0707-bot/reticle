//! 广告 / 分析 / 遥测 / 指纹拦截规则（>200 条，CDP `Network.setBlockedURLs` 通配符）。
//!
//! 每条规则是 CDP 认的 URL 通配模式（`*` 任意串）。`*<host>*` 覆盖该主机全部请求；
//! 额外的路径模式覆盖常见像素 / 脚本 / 事件端点。默认关闭（`--block-trackers` 才启用）。

use std::sync::OnceLock;

/// 追踪器 / 广告 / 遥测主机（命中即拦整域）。
const TRACKER_HOSTS: &[&str] = &[
    // Google 广告与分析
    "doubleclick.net",
    "google-analytics.com",
    "googletagmanager.com",
    "googlesyndication.com",
    "googleadservices.com",
    "google-analytics.cn",
    "urchin.com",
    "googletagservices.com",
    "2mdn.net",
    "admob.com",
    "googlesyndication.cn",
    // Meta / TikTok / 社交像素
    "connect.facebook.net",
    "facebook.com/tr",
    "pixel.facebook.com",
    "an.facebook.com",
    "analytics.tiktok.com",
    "ads.tiktok.com",
    "pixel.tiktok.com",
    "business-api.tiktok.com",
    "snap.licdn.com",
    "px.ads.linkedin.com",
    "ads.linkedin.com",
    "static.ads-twitter.com",
    "ads-twitter.com",
    "analytics.twitter.com",
    "t.co/i/adsct",
    "sc-static.net",
    "tr.snapchat.com",
    "ads.pinterest.com",
    "ct.pinterest.com",
    "pintrk.com",
    "ads.reddit.com",
    "alb.reddit.com",
    "analytics.pointdrive.linkedin.com",
    // 国内统计
    "hm.baidu.com",
    "tongji.baidu.com",
    "push.zhanzhang.baidu.com",
    "cpro.baidustatic.com",
    "pos.baidu.com",
    "s4.cnzz.com",
    "s9.cnzz.com",
    "s11.cnzz.com",
    "s95.cnzz.com",
    "cnzz.com/z_stat",
    "w.cnzz.com",
    "zstatic.cnzz.com",
    "umeng.com",
    "ulogs.umeng.com",
    "analytics.umeng.com",
    "alogs.umeng.com",
    "oc.umeng.com",
    "gw.alicdn.com/umeng",
    "51.la",
    "sdk.51.la",
    "s10.cnzz.net",
    "growingio.com",
    "gio.com",
    "xg.growingio.com",
    "sensorsdata.cn",
    "sensorsdata.com",
    "sa.sensorsdata.cn",
    "data.miaozhen.com",
    "miaozhen.com",
    "mmstat.com",
    "atanx.alicdn.com",
    "tanx.com",
    "alimama.com",
    "pangolin-sdk-toutiao.com",
    "ad.oceanengine.com",
    "log.snssdk.com",
    "applog.snssdk.com",
    "is.snssdk.com",
    "mon.snssdk.com",
    "frontier.snssdk.com",
    "dig.bdurl.net",
    "hmcdn.baidu.com",
    "hmma.baidu.com",
    "cnzz.mmstat.com",
    "wumii.com",
    "51yes.com",
    "statcounter.com",
    // 行为分析 / 回放 / 会话录制
    "hotjar.com",
    "static.hotjar.com",
    "script.hotjar.com",
    "fullstory.com",
    "fs.fullstory.com",
    "clarity.ms",
    "www.clarity.ms",
    "mixpanel.com",
    "api.mixpanel.com",
    "cdn.mxpnl.com",
    "segment.com",
    "api.segment.io",
    "cdn.segment.com",
    "amplitude.com",
    "api.amplitude.com",
    "cdn.amplitude.com",
    "heap.io",
    "heapanalytics.com",
    "quantserve.com",
    "quantcount.com",
    "smartlook.com",
    "luckyorange.com",
    "mouseflow.com",
    "crazyegg.com",
    "inspectlet.com",
    "logrocket.com",
    "l.rw.rw",
    "yandex.ru/metrika",
    "mc.yandex.ru",
    "top-fwz1.mail.ru",
    // 错误监控 / RUM / APM（页面外发遥测）
    "sentry.io",
    "browser.sentry-cdn.com",
    "js.sentry-cdn.com",
    "datadoghq-browser-agent.com",
    "browser-intake-datadoghq.com",
    "newrelic.com",
    "bam.nr-data.net",
    "js-agent.newrelic.com",
    "nr-data.net",
    "bugsnag.com",
    "rollbar.com",
    "raygun.io",
    // 展示广告 / 再营销
    "taboola.com",
    "cdn.taboola.com",
    "trc.taboola.com",
    "outbrain.com",
    "widgets.outbrain.com",
    "log.outbrain.com",
    "criteo.com",
    "static.criteo.net",
    "bid.criteo.com",
    "dis.criteo.com",
    "adroll.com",
    "d.adroll.com",
    "rubiconproject.com",
    "pubmatic.com",
    "openx.net",
    "casalemedia.com",
    "adnxs.com",
    "adsrvr.org",
    "teads.tv",
    "3lift.com",
    "sharethrough.com",
    "media.net",
    "mgid.com",
    "revcontent.com",
    "zergnet.com",
    // 指纹 / 设备识别
    "fingerprintjs.com",
    "fpjs.io",
    "api.fpjs.io",
    "cdn.fpjs.io",
    "fpapi.ru",
    "fingerprint.com",
    "deviceatlas.com",
    // 其它常见遥测
    "branch.io",
    "app.adjust.com",
    "adjust.com",
    "kochava.com",
    "appsflyer.com",
    "attribution.appsflyer.com",
    "onesignal.com",
    "onesignal.cn",
    "getui.com",
    "igexin.com",
    "jpush.cn",
    "umengcloud.com",
    "mob.com",
    "mobsf.com",
];

/// 额外的路径 / 脚本模式（覆盖自托管 / 同域部署的常见追踪端点）。
const TRACKER_PATTERNS: &[&str] = &[
    "*/gtag/js*",
    "*/gtag/destination*",
    "*/analytics.js*",
    "*/ga.js*",
    "*/collect?v=*",
    "*/g/collect*",
    "*/pagead/js/adsbygoogle.js*",
    "*/adsbygoogle.js*",
    "*/pixel.js*",
    "*/pixel.gif*",
    "*/pixel.png*",
    "*/pixel.gif?*",
    "*/track.gif*",
    "*/track.gif?*",
    "*/tr?id=*&ev=*",
    "*/fbevents.js*",
    "*/fbq.js*",
    "*/facebook-pixel*",
    "*/tiktok-pixel*",
    "*/analytics.tiktok*",
    "*/sdk.js?*",
    "*/hotjar-*.js*",
    "*/clarity.js*",
    "*/session-recording*",
    "*/s/zz.js*",
    "*/mixpanel-*.js*",
    "*/segment.min.js*",
    "*/amplitude-*.js*",
    "*/sentry.bundle*",
    "*/browser.min.js*",
    "*/newrelic.js*",
    "*/nr-loader-*",
    "*/pixel-loader.js*",
    "*/tag.js?id=AW-*",
    "*/tag.js?id=G-*",
    "*/gtm.js*",
    "*/gtm.js?id=*",
    "*/ns.html?id=GTM-*",
    "*/hm.js*",
    "*/hm.js?*",
    "*/baidu-analytics*",
    "*/statistics.js*",
    "*/tracker.js*",
    "*/telemetry*",
    "*/beacon.js*",
    "*/beacon?*",
    "*/impression?*",
    "*/impressions*",
    "*/ad-click*",
    "*/adclick*",
    "*/adview*",
    "*/adx/*",
    "*/prebid*",
    "*/prebid.js*",
    "*/pubmatic*",
    "*/ads.js*",
    "*/advert.js*",
    "*/adsbygoogle*",
    "*/ad-banner*",
    "*/banner-ad*",
    "*/sponsored*",
    "*/popunder*",
    "*/popup.js*",
    "*/push-notification*",
    "*/onesignal*",
    "*/pushwoosh*",
    "*/web-push*",
    "*/service-worker.js?push*",
    "*/anti-fraud*",
    "*/antifraud*",
    "*/bot-detect*",
    "*/botdetect*",
    "*/captcha.js*",
    "*/fingerprint*",
    "*/fp.min.js*",
    "*/client-hints*",
    "*/device-fingerprint*",
    "*/canvas-fingerprint*",
    "*/webgl-fingerprint*",
    "*/audio-fingerprint*",
    "*/browser-fingerprint*",
    "*/click-tracker*",
    "*/link-tracker*",
    "*/outbound-click*",
    "*/outbound.js*",
    "*/scroll-depth*",
    "*/heatmap*",
    "*/heat-map*",
    "*/session-replay*",
    "*/sessionrecording*",
    "*/log-replay*",
    "*/rum.js*",
    "*/rum.min.js*",
    "*/apm.js*",
    "*/metrics.js*",
    "*/metrics?*",
    "*/stats.js*",
    "*/stat.php*",
    "*/counter.php*",
    "*/count.php*",
    "*/track.php*",
    "*/collect.php*",
];

/// 全部拦截规则（懒加载缓存；≥200 条）。
pub fn rules() -> &'static [String] {
    static RULES: OnceLock<Vec<String>> = OnceLock::new();
    RULES.get_or_init(|| {
        let mut out = Vec::with_capacity(TRACKER_HOSTS.len() + TRACKER_PATTERNS.len());
        for host in TRACKER_HOSTS {
            out.push(format!("*{host}*"));
        }
        for p in TRACKER_PATTERNS {
            out.push((*p).to_string());
        }
        // 真去重（dedup 只去相邻重复）；保留原顺序。
        let mut seen = std::collections::HashSet::new();
        out.retain(|r| seen.insert(r.clone()));
        out
    })
}

/// 规则条数（测试与文档用）。
pub fn rule_count() -> usize {
    rules().len()
}

/// 给 `Network.setBlockedURLs` 的 `urls` 数组。
pub fn rules_json() -> serde_json::Value {
    serde_json::Value::Array(
        rules()
            .iter()
            .map(|s| serde_json::Value::String(s.clone()))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_least_200_rules_and_all_wildcard_shapes() {
        assert!(rule_count() >= 200, "rule_count={}", rule_count());
        for r in rules() {
            assert!(!r.is_empty());
            assert!(r.contains('*'), "规则应含通配符: {r}");
        }
    }

    #[test]
    fn covers_headline_trackers() {
        let joined = rules().join("\n");
        for key in [
            "doubleclick.net",
            "googletagmanager.com",
            "google-analytics.com",
            "connect.facebook.net",
            "analytics.tiktok.com",
            "hm.baidu.com",
            "umeng.com",
            "hotjar.com",
            "clarity.ms",
            "mixpanel.com",
            "sentry.io",
            "taboola.com",
            "criteo.com",
            "fingerprintjs.com",
            "fpjs.io",
        ] {
            assert!(joined.contains(key), "缺少高命中规则: {key}");
        }
    }

    #[test]
    fn rules_json_is_array_of_strings() {
        let v = rules_json();
        assert_eq!(v.as_array().map(|a| a.len()), Some(rule_count()));
        assert!(v[0].is_string());
    }
}
