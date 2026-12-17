/* ==========================================================================
   iPhone Link v5.1.0 - Official Interactive Website Script (Pure Native Rust)
   Zero Emoji - 100% Inline Vector SVG Icons - Obsidian Carbon & Apple Daylight
   ========================================================================== */
(function () {
  "use strict";

  var siteLang = "id";
  var siteTheme = "dark";

  var SVG_MOON = '<svg class="ui-icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z"/></svg>';
  var SVG_SUN = '<svg class="ui-icon" viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="4"/><path d="M12 2v2"/><path d="M12 20v2"/><path d="m4.93 4.93 1.41 1.41"/><path d="m17.66 17.66 1.41 1.41"/><path d="M2 12h2"/><path d="M20 12h2"/><path d="m6.34 17.66-1.41 1.41"/><path d="m19.07 4.93-1.41 1.41"/></svg>';
  var SVG_VOL_ON = '<svg class="ui-icon ico-sm" viewBox="0 0 24 24" aria-hidden="true"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><path d="M15.54 8.46a5 5 0 0 1 0 7.07"/><path d="M19.07 4.93a10 10 0 0 1 0 14.14"/></svg>';
  var SVG_VOL_OFF = '<svg class="ui-icon ico-sm" viewBox="0 0 24 24" aria-hidden="true"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><line x1="22" x2="16" y1="9" y2="15"/><line x1="16" x2="22" y1="9" y2="15"/></svg>';
  var SVG_CHECK_12 = '<svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><polyline points="20 6 9 17 4 12"/></svg>';
  var SVG_WARN_12 = '<svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="10"/><line x1="12" x2="12" y1="8" y2="12"/><line x1="12" x2="12.01" y1="16" y2="16"/></svg>';

  var APP_SVGS = {
    notes: '<svg viewBox="0 0 24 24"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/><line x1="16" x2="8" y1="13" y2="13"/><line x1="16" x2="8" y1="17" y2="17"/></svg>',
    instagram: '<svg viewBox="0 0 24 24"><rect width="20" height="20" x="2" y="2" rx="5"/><path d="M16 11.37A4 4 0 1 1 12.63 8 4 4 0 0 1 16 11.37z"/><line x1="17.5" x2="17.51" y1="6.5" y2="6.5"/></svg>',
    efootball: '<svg viewBox="0 0 24 24"><line x1="6" x2="10" y1="12" y2="12"/><line x1="8" x2="8" y1="10" y2="14"/><line x1="15" x2="15.01" y1="13" y2="13"/><line x1="18" x2="18.01" y1="11" y2="11"/><rect width="20" height="12" x="2" y="6" rx="2"/></svg>',
    youtube: '<svg viewBox="0 0 24 24"><polygon points="6 3 20 12 6 21 6 3"/></svg>',
    control: '<svg viewBox="0 0 24 24"><line x1="4" x2="20" y1="21" y2="21"/><line x1="4" x2="20" y1="14" y2="14"/><line x1="4" x2="20" y1="7" y2="7"/><circle cx="9" cy="7" r="2"/><circle cx="15" cy="14" r="2"/><circle cx="10" cy="21" r="2"/></svg>',
    recents: '<svg viewBox="0 0 24 24"><polygon points="12 2 2 7 12 12 22 7 12 2"/><polyline points="2 17 12 22 22 17"/><polyline points="2 12 12 17 22 12"/></svg>',
    lockscreen: '<svg viewBox="0 0 24 24"><rect width="18" height="11" x="3" y="11" rx="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/></svg>',
    safari: '<svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="10"/><polygon points="16.24 7.76 14.12 14.12 7.76 16.24 9.88 9.88 16.24 7.76"/></svg>',
    photos: '<svg viewBox="0 0 24 24"><rect width="18" height="18" x="3" y="3" rx="2"/><circle cx="9" cy="9" r="2"/><path d="m21 15-3.086-3.086a2 2 0 0 0-2.828 0L6 21"/></svg>',
    calendar: '<svg viewBox="0 0 24 24"><rect width="18" height="18" x="3" y="4" rx="2"/><line x1="16" x2="16" y1="2" y2="6"/><line x1="8" x2="8" y1="2" y2="6"/><line x1="3" x2="21" y1="10" y2="10"/></svg>',
    clock: '<svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="10"/><polyline points="12 6 12 12 16 14"/></svg>',
    files: '<svg viewBox="0 0 24 24"><path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z"/></svg>'
  };

  /* --------------------------------------------------------------------------
     1. THEME SWITCHER (OBSIDIAN CARBON #09090B <-> APPLE DAYLIGHT #F5F5F7)
     -------------------------------------------------------------------------- */
  var rootHtml = document.documentElement;
  var siteThemeBtn = document.getElementById("btn-site-theme");
  var siteThemeIcon = document.getElementById("site-theme-icon");
  var metaThemeColor = document.querySelector('meta[name="theme-color"]');

  function applySiteTheme(theme) {
    siteTheme = theme === "light" ? "light" : "dark";
    rootHtml.setAttribute("data-theme", siteTheme);
    if (siteThemeIcon) {
      siteThemeIcon.innerHTML = siteTheme === "light" ? SVG_SUN : SVG_MOON;
    }
    if (metaThemeColor) {
      metaThemeColor.setAttribute("content", siteTheme === "light" ? "#F5F5F7" : "#09090B");
    }
    try {
      localStorage.setItem("il_site_theme", siteTheme);
    } catch (e) {}
  }

  try {
    var savedTheme = localStorage.getItem("il_site_theme");
    if (savedTheme === "light" || savedTheme === "dark") {
      applySiteTheme(savedTheme);
    }
  } catch (e) {}

  if (siteThemeBtn) {
    siteThemeBtn.addEventListener("click", function () {
      applySiteTheme(siteTheme === "dark" ? "light" : "dark");
    });
  }

  /* --------------------------------------------------------------------------
     2. OPTICAL LIQUID GLASS NAVBAR, MOBILE NAV & SCROLL REVEAL
     -------------------------------------------------------------------------- */
  var floatingNav = document.getElementById("floating-nav");
  var mobileToggle = document.getElementById("btn-mobile-nav");
  var navLinksEl = document.getElementById("nav-links");
  var navSlidingPill = document.getElementById("nav-sliding-pill");
  var activeNavLink = null;
  var syncNavPillToActive = function () {};

  if (floatingNav) {
    floatingNav.addEventListener("pointermove", function (e) {
      var rect = floatingNav.getBoundingClientRect();
      var px = Math.round(((e.clientX - rect.left) / Math.max(1, rect.width)) * 100);
      var py = Math.round(((e.clientY - rect.top) / Math.max(1, rect.height)) * 100);
      floatingNav.style.setProperty("--nav-mx", px + "%");
      floatingNav.style.setProperty("--nav-my", py + "%");
    });

    var updateNavScrolled = function () {
      floatingNav.classList.toggle("is-scrolled", window.scrollY > 24);
    };
    updateNavScrolled();
    window.addEventListener("scroll", updateNavScrolled, { passive: true });
  }

  function setMobileNavOpen(willOpen) {
    if (navLinksEl) {
      navLinksEl.classList.toggle("is-open", !!willOpen);
      navLinksEl.classList.toggle("open", !!willOpen);
    }
    if (floatingNav) {
      floatingNav.classList.toggle("is-open", !!willOpen);
    }
    if (mobileToggle) {
      mobileToggle.setAttribute("aria-expanded", willOpen ? "true" : "false");
    }
  }

  if (navLinksEl) {
    var navAnchors = Array.prototype.slice.call(navLinksEl.querySelectorAll("a"));
    if (navAnchors.length > 0) {
      activeNavLink = navAnchors[0];
    }

    var moveNavSlidingPill = function (targetLink) {
      if (!navSlidingPill) return;
      if (!targetLink || window.innerWidth <= 1080) {
        navSlidingPill.style.opacity = "0";
        return;
      }
      var parent = navSlidingPill.offsetParent || navLinksEl;
      var parentRect = parent.getBoundingClientRect();
      var linkRect = targetLink.getBoundingClientRect();
      if (linkRect.width <= 0 || parentRect.width <= 0) return;
      var scaleX = parent.offsetWidth > 0 ? (parentRect.width / parent.offsetWidth) : 1;
      if (!isFinite(scaleX) || scaleX <= 0.1) scaleX = 1;
      var unscaledLeft = (linkRect.left - parentRect.left) / scaleX - parent.clientLeft + parent.scrollLeft;
      var unscaledW = linkRect.width / scaleX;
      var targetW = Math.max(unscaledW, 0);
      var targetLeft = unscaledLeft + (unscaledW - targetW) / 2;
      navSlidingPill.dataset.x = targetLeft.toFixed(2);
      navSlidingPill.dataset.w = targetW.toFixed(2);
      navSlidingPill.style.width = targetW.toFixed(2) + "px";
      navSlidingPill.style.transform = "translate3d(" + targetLeft.toFixed(2) + "px, 0, 0)";
      navSlidingPill.style.opacity = "1";
    };

    syncNavPillToActive = function () {
      navAnchors.forEach(function (a) {
        a.classList.toggle("is-active", a === activeNavLink);
      });
      if (activeNavLink) {
        moveNavSlidingPill(activeNavLink);
      }
    };

    navAnchors.forEach(function (a) {
      a.addEventListener("mouseenter", function () {
        moveNavSlidingPill(a);
      });
      a.addEventListener("focus", function () {
        moveNavSlidingPill(a);
      });
      a.addEventListener("click", function () {
        activeNavLink = a;
        syncNavPillToActive();
        setMobileNavOpen(false);
      });
    });

    navLinksEl.addEventListener("mouseleave", function () {
      syncNavPillToActive();
    });

    window.addEventListener("resize", function () {
      if (window.innerWidth > 1080) {
        setMobileNavOpen(false);
      }
      syncNavPillToActive();
      requestAnimationFrame(syncNavPillToActive);
    });

    if (window.matchMedia) {
      var mqDesktop = window.matchMedia("(min-width: 1081px)");
      if (mqDesktop && mqDesktop.addEventListener) {
        mqDesktop.addEventListener("change", function (ev) {
          if (ev.matches) {
            setMobileNavOpen(false);
            syncNavPillToActive();
            requestAnimationFrame(syncNavPillToActive);
          }
        });
      }
    }

    if ("ResizeObserver" in window) {
      var navResizeObs = new ResizeObserver(function () {
        requestAnimationFrame(syncNavPillToActive);
      });
      navResizeObs.observe(navLinksEl);
    }

    if (floatingNav) {
      floatingNav.addEventListener("transitionend", function (e) {
        if (e.propertyName === "transform") {
          syncNavPillToActive();
        }
      });
    }

    if ("IntersectionObserver" in window) {
      var linkById = {};
      navAnchors.forEach(function (a) {
        var href = a.getAttribute("href") || "";
        if (href.charAt(0) === "#" && href.length > 1) {
          linkById[href.slice(1)] = a;
        }
      });
      var navSpy = new IntersectionObserver(function (entries) {
        entries.forEach(function (entry) {
          if (entry.isIntersecting && linkById[entry.target.id]) {
            activeNavLink = linkById[entry.target.id];
            syncNavPillToActive();
          }
        });
      }, { rootMargin: "-35% 0px -50% 0px", threshold: 0.01 });
      Object.keys(linkById).forEach(function (id) {
        var sec = document.getElementById(id);
        if (sec) navSpy.observe(sec);
      });
    }

    window.addEventListener("scroll", function () {
      if (navAnchors.length > 0 && (window.innerHeight + window.scrollY) >= (document.documentElement.scrollHeight - 48)) {
        var lastAnchor = navAnchors[navAnchors.length - 1];
        if (activeNavLink !== lastAnchor) {
          activeNavLink = lastAnchor;
          syncNavPillToActive();
        }
      }
    }, { passive: true });

    syncNavPillToActive();
    requestAnimationFrame(syncNavPillToActive);
    if (document.readyState === "loading") {
      document.addEventListener("DOMContentLoaded", function () {
        syncNavPillToActive();
        requestAnimationFrame(syncNavPillToActive);
      });
    }
    window.addEventListener("load", function () {
      syncNavPillToActive();
      requestAnimationFrame(syncNavPillToActive);
    });
    if (document.fonts && document.fonts.ready) {
      document.fonts.ready.then(function () {
        syncNavPillToActive();
        requestAnimationFrame(syncNavPillToActive);
      });
    }
  }

  if (mobileToggle && navLinksEl) {
    mobileToggle.addEventListener("click", function (e) {
      e.stopPropagation();
      var currentlyOpen = navLinksEl.classList.contains("is-open") || navLinksEl.classList.contains("open");
      setMobileNavOpen(!currentlyOpen);
    });
    document.addEventListener("click", function (e) {
      if (floatingNav && !floatingNav.contains(e.target)) {
        setMobileNavOpen(false);
      }
    });
    document.addEventListener("keydown", function (e) {
      if (e.key === "Escape") {
        setMobileNavOpen(false);
      }
    });
  }

  var revealEls = document.querySelectorAll(".reveal");
  if ("IntersectionObserver" in window) {
    var io = new IntersectionObserver(function (entries) {
      entries.forEach(function (entry) {
        if (entry.isIntersecting) {
          entry.target.classList.add("visible");
          io.unobserve(entry.target);
        }
      });
    }, { threshold: 0.08, rootMargin: "0px 0px -30px 0px" });
    revealEls.forEach(function (el) { io.observe(el); });
  } else {
    revealEls.forEach(function (el) { el.classList.add("visible"); });
  }

  /* --------------------------------------------------------------------------
     3. CURSOR GLOW TRACKING, GITHUB STARS & LIVE RELEASES COUNTER
     -------------------------------------------------------------------------- */
  var INTERACTIVE_GLOW_SELECTOR = [
    ".bento-card",
    ".lead-metric-box",
    ".evo-table-card",
    ".conn-card",
    ".pipe-node",
    ".stat-card",
    ".bar-chart-card",
    ".custom-card",
    "#fitur-v51",
    ".v51-pillar-card",
    ".timeline-card",
    ".dl-card",
    ".v5-upgrade-banner",
    ".smartscreen-card",
    ".ss-step",
    ".sha-bar",
    ".community-card",
    ".creator-card",
    ".faq-item",
    ".glass-table-card",
    ".glass-panel",
    ".tl-card",
    ".trust-box",
    ".privacy-card"
  ].join(", ");

  function updateCardGlow(card, clientX, clientY) {
    var rect = card.getBoundingClientRect();
    var x = Math.round((clientX - rect.left) * 10) / 10 + "px";
    var y = Math.round((clientY - rect.top) * 10) / 10 + "px";
    card.style.setProperty("--mouse-x", x);
    card.style.setProperty("--mouse-y", y);
    card.style.setProperty("--mx", x);
    card.style.setProperty("--my", y);
  }

  document.querySelectorAll(INTERACTIVE_GLOW_SELECTOR).forEach(function (card) {
    card.addEventListener("mousemove", function (e) {
      updateCardGlow(card, e.clientX, e.clientY);
    }, { passive: true });
    card.addEventListener("pointermove", function (e) {
      updateCardGlow(card, e.clientX, e.clientY);
    }, { passive: true });
  });

  var LIVE_STATS_STORAGE_KEY = "iphone_link_live_stats_v5";
  var LIVE_STATS_COOLDOWN_MS = 60 * 1000;
  var LIVE_STATS_POLL_MS = 180 * 1000;
  var LIVE_STATS_MAX_PAGES = 5;
  var BASELINE_DOWNLOADS = 4984;

  var ghStarNumEl = document.getElementById("gh-star-num");
  var liveDlCountEl = document.getElementById("live-download-count");
  var creatorDlCountEl = document.getElementById("creator-download-count");
  var latestLiveDownloads = BASELINE_DOWNLOADS;
  var latestLiveStars = null;
  var lastLiveStatsFetchAt = 0;
  var liveStatsFetchInFlight = false;

  function formatLiveDownloadText(count, lang) {
    var safeNum = (typeof count === "number" && isFinite(count) && count > 0)
      ? Math.floor(count)
      : BASELINE_DOWNLOADS;
    var activeLang = lang === "en" ? "en" : "id";
    var loc = activeLang === "en" ? "en-US" : "id-ID";
    try {
      return Number(safeNum).toLocaleString(loc) + "+";
    } catch (e) {
      return String(safeNum) + "+";
    }
  }

  function pulseLiveStatEl(el) {
    if (!el) return;
    el.classList.remove("is-updated");
    void el.offsetWidth;
    el.classList.add("is-updated");
    window.setTimeout(function () {
      el.classList.remove("is-updated");
    }, 600);
  }

  function renderLiveGitHubStats(lang, highlightDownloads, highlightStars) {
    var activeLang = (lang || siteLang || "id") === "en" ? "en" : "id";
    var formattedDownloads = formatLiveDownloadText(latestLiveDownloads, activeLang);
    if (liveDlCountEl) {
      liveDlCountEl.textContent = formattedDownloads;
      if (highlightDownloads) pulseLiveStatEl(liveDlCountEl);
    }
    if (creatorDlCountEl) {
      creatorDlCountEl.textContent = formattedDownloads;
      if (highlightDownloads) pulseLiveStatEl(creatorDlCountEl);
    }
    if (ghStarNumEl && typeof latestLiveStars === "number" && isFinite(latestLiveStars) && latestLiveStars > 0) {
      ghStarNumEl.textContent = String(Math.floor(latestLiveStars));
      if (highlightStars) pulseLiveStatEl(ghStarNumEl);
    }
  }

  function readCachedLiveStats() {
    try {
      var raw = localStorage.getItem(LIVE_STATS_STORAGE_KEY);
      if (!raw) return null;
      var parsed = JSON.parse(raw);
      return parsed && typeof parsed === "object" ? parsed : null;
    } catch (e) {
      return null;
    }
  }

  function writeCachedLiveStats(payload) {
    try {
      localStorage.setItem(LIVE_STATS_STORAGE_KEY, JSON.stringify(payload));
    } catch (e) {}
  }

  function parseNextLinkUrl(linkHeader) {
    if (!linkHeader || typeof linkHeader !== "string") return null;
    var nextRegex = new RegExp('<([^>]+)>\\s*;\\s*rel="next"', "i");
    var m = nextRegex.exec(linkHeader);
    return m && m[1] ? m[1] : null;
  }

  function fetchAllReleaseDownloads() {
    if (typeof fetch !== "function") return Promise.resolve(null);
    var total = 0;
    var page = 0;
    var nextUrl = "https://api.github.com/repos/kelvindaniyar/iphone-link/releases?per_page=100";

    function fetchPage(url) {
      if (!url || page >= LIVE_STATS_MAX_PAGES) {
        return Promise.resolve(total > 0 ? total : null);
      }
      page += 1;
      return fetch(url, { cache: "no-store" })
        .then(function (r) {
          if (!r || !r.ok) return null;
          var linkHdr = r.headers ? r.headers.get("Link") : null;
          return r.json().then(function (releases) {
            if (!Array.isArray(releases)) return null;
            releases.forEach(function (rel) {
              if (rel && Array.isArray(rel.assets)) {
                rel.assets.forEach(function (asset) {
                  if (asset && typeof asset.download_count === "number" && asset.download_count > 0) {
                    total += asset.download_count;
                  }
                });
              }
            });
            var following = parseNextLinkUrl(linkHdr);
            if (following && page < LIVE_STATS_MAX_PAGES) {
              return fetchPage(following);
            }
            return total > 0 ? total : null;
          });
        })
        .catch(function () {
          return total > 0 ? total : null;
        });
    }

    return fetchPage(nextUrl);
  }

  function fetchRepoStars() {
    if (typeof fetch !== "function") return Promise.resolve(null);
    return fetch("https://api.github.com/repos/kelvindaniyar/iphone-link", { cache: "no-store" })
      .then(function (r) {
        if (!r || !r.ok) return null;
        return r.json();
      })
      .then(function (repo) {
        if (repo && typeof repo.stargazers_count === "number" && isFinite(repo.stargazers_count) && repo.stargazers_count > 0) {
          return Math.floor(repo.stargazers_count);
        }
        return null;
      })
      .catch(function () {
        return null;
      });
  }

  function refreshLiveGitHubStats(force) {
    if (typeof fetch !== "function" || liveStatsFetchInFlight) return;
    var now = Date.now();
    if (!force && lastLiveStatsFetchAt > 0 && (now - lastLiveStatsFetchAt) < LIVE_STATS_COOLDOWN_MS) {
      return;
    }
    liveStatsFetchInFlight = true;
    lastLiveStatsFetchAt = now;

    Promise.all([fetchAllReleaseDownloads(), fetchRepoStars()])
      .then(function (results) {
        var nextDownloads = results[0];
        var nextStars = results[1];
        var dlIncreased = false;
        var starsIncreased = false;

        if (typeof nextDownloads === "number" && isFinite(nextDownloads) && nextDownloads > 0) {
          dlIncreased = nextDownloads > latestLiveDownloads;
          latestLiveDownloads = nextDownloads;
        }
        if (typeof nextStars === "number" && isFinite(nextStars) && nextStars > 0) {
          starsIncreased = latestLiveStars !== null && nextStars > latestLiveStars;
          latestLiveStars = nextStars;
        }

        if (nextDownloads !== null || nextStars !== null) {
          writeCachedLiveStats({
            downloads: latestLiveDownloads,
            stars: latestLiveStars,
            fetchedAt: Date.now()
          });
          renderLiveGitHubStats(siteLang, dlIncreased, starsIncreased);
        }
      })
      .catch(function () {})
      .then(function () {
        liveStatsFetchInFlight = false;
      });
  }

  (function initLiveGitHubStats() {
    var cached = readCachedLiveStats();
    if (cached) {
      if (typeof cached.downloads === "number" && isFinite(cached.downloads) && cached.downloads > latestLiveDownloads) {
        latestLiveDownloads = Math.floor(cached.downloads);
      }
      if (typeof cached.stars === "number" && isFinite(cached.stars) && cached.stars > 0) {
        latestLiveStars = Math.floor(cached.stars);
      }
      if (typeof cached.fetchedAt === "number" && isFinite(cached.fetchedAt) && cached.fetchedAt > 0) {
        lastLiveStatsFetchAt = cached.fetchedAt;
      }
    }

    renderLiveGitHubStats(siteLang, false, false);

    if (!cached || !lastLiveStatsFetchAt || (Date.now() - lastLiveStatsFetchAt) >= LIVE_STATS_COOLDOWN_MS) {
      refreshLiveGitHubStats(false);
    }

    window.setInterval(function () {
      if (document.visibilityState === "visible") {
        refreshLiveGitHubStats(false);
      }
    }, LIVE_STATS_POLL_MS);

    document.addEventListener("visibilitychange", function () {
      if (document.visibilityState === "visible") {
        refreshLiveGitHubStats(false);
      }
    });

    window.addEventListener("focus", function () {
      refreshLiveGitHubStats(false);
    });
  })();

  /* --------------------------------------------------------------------------
     4. HERO 3D INTERACTIVE DEVICE STACK
     -------------------------------------------------------------------------- */
  var HERO_ORDER = ["iphone17", "iphone11", "ipad", "gaming"];
  var HERO_META = {
    iphone17: {
      title: { id: "iPhone 17 Pro", en: "iPhone 17 Pro" },
      sub: { id: "iOS 17-27 · Suara Tanpa Bluetooth · Kirim File · Clipboard", en: "iOS 17-27 · Direct Audio · Two-Way Files · Universal Clipboard" }
    },
    iphone11: {
      title: { id: "iPhone 11 Pro Max", en: "iPhone 11 Pro Max" },
      sub: { id: "iOS 17-27 · Notch Terkalibrasi · Native Rust", en: "iOS 17-27 · Calibrated Notch · Native Rust" }
    },
    ipad: {
      title: { id: "iPad (4:3)", en: "iPad (4:3)" },
      sub: { id: "iPadOS 17-27 · Layar Luas 4:3 Bebas Potong", en: "iPadOS 17-27 · Full 4:3 View With Zero Black Bars" }
    },
    gaming: {
      title: { id: "Landscape Gaming 270 deg", en: "Landscape Gaming 270 deg" },
      sub: { id: "eFootball 2027 · 60 FPS & Kontrol Trackpad Halus", en: "eFootball 2027 · 60 FPS & Smooth Trackpad Control" }
    }
  };

  var activeHeroDev = "iphone17";
  var heroHovered = false;
  var heroMorphState = "bubbles";
  var heroStage = document.getElementById("hero-stack-stage");
  var heroCaptionTitle = document.getElementById("hero-caption-title");
  var heroCaptionText = document.getElementById("hero-caption-text");
  var heroPills = document.querySelectorAll("[data-hero-dev]");
  var heroDots = document.querySelectorAll("[data-stack-target]");
  var stackCards = document.querySelectorAll("[data-stack-device]");
  var heroBubble = document.getElementById("hero-liquid-bubble");
  var heroBubbleSm = document.getElementById("hero-liquid-bubble-sm");
  var heroBubblePulseTimer = null;
  var heroMorphTimer = null;
  var heroCarouselTimer = null;

  function triggerHeroBubblePulse() {
    [heroBubble, heroBubbleSm].forEach(function (el) {
      if (!el) return;
      el.classList.remove("is-pulsing");
      void el.offsetWidth;
      el.classList.add("is-pulsing");
    });
    clearTimeout(heroBubblePulseTimer);
    heroBubblePulseTimer = setTimeout(function () {
      if (heroBubble) heroBubble.classList.remove("is-pulsing");
      if (heroBubbleSm) heroBubbleSm.classList.remove("is-pulsing");
    }, 720);
  }

  function setHeroScreenMorphState(nextState) {
    heroMorphState = nextState === "widgets" ? "widgets" : "bubbles";
    if (heroStage) {
      heroStage.setAttribute("data-morph-state", heroMorphState);
    }
    return heroMorphState;
  }

  function startHeroMorphTimer() {
    clearInterval(heroMorphTimer);
    heroMorphTimer = setInterval(function () {
      setHeroScreenMorphState(heroMorphState === "bubbles" ? "widgets" : "bubbles");
    }, 2700);
  }

  window.toggleHeroScreenMorphState = function (forceState) {
    var next = (forceState === "bubbles" || forceState === "widgets")
      ? forceState
      : (heroMorphState === "bubbles" ? "widgets" : "bubbles");
    setHeroScreenMorphState(next);
    if (heroStage) {
      startHeroMorphTimer();
    }
    return next;
  };

  function updateHeroStack(devKey) {
    if (!HERO_META[devKey]) return;
    var changed = activeHeroDev !== devKey;
    activeHeroDev = devKey;
    var idx = HERO_ORDER.indexOf(devKey);
    var slots = ["front", "right", "back", "left"];

    stackCards.forEach(function (card) {
      var cKey = card.getAttribute("data-stack-device");
      var cIdx = HERO_ORDER.indexOf(cKey);
      var offset = (cIdx - idx + HERO_ORDER.length) % HERO_ORDER.length;
      var slot = slots[offset];
      card.setAttribute("data-pos", slot);
      card.classList.toggle("is-front", slot === "front");
    });

    heroPills.forEach(function (btn) {
      btn.classList.toggle("is-active", btn.getAttribute("data-hero-dev") === devKey);
    });
    heroDots.forEach(function (dot) {
      var isAct = dot.getAttribute("data-stack-target") === devKey;
      dot.classList.toggle("is-active", isAct);
      dot.setAttribute("aria-selected", isAct ? "true" : "false");
    });

    var meta = HERO_META[devKey];
    if (heroCaptionTitle) {
      heroCaptionTitle.textContent = meta.title[siteLang] || meta.title.id;
    }
    if (heroCaptionText) {
      heroCaptionText.textContent = meta.sub[siteLang] || meta.sub.id;
    }
    if (changed) {
      triggerHeroBubblePulse();
    }
  }

  function startHeroCarouselTimer() {
    clearInterval(heroCarouselTimer);
    heroCarouselTimer = setInterval(function () {
      if (!heroHovered) {
        var nextIdx = (HERO_ORDER.indexOf(activeHeroDev) + 1) % HERO_ORDER.length;
        updateHeroStack(HERO_ORDER[nextIdx]);
      }
    }, 5000);
  }

  heroPills.forEach(function (btn) {
    btn.addEventListener("click", function () {
      updateHeroStack(btn.getAttribute("data-hero-dev"));
      startHeroCarouselTimer();
    });
  });

  heroDots.forEach(function (dot) {
    dot.addEventListener("click", function () {
      updateHeroStack(dot.getAttribute("data-stack-target"));
      startHeroCarouselTimer();
    });
  });

  stackCards.forEach(function (card) {
    card.addEventListener("click", function () {
      var devKey = card.getAttribute("data-stack-device");
      if (devKey === activeHeroDev) {
        window.toggleHeroScreenMorphState();
      } else {
        updateHeroStack(devKey);
      }
      startHeroCarouselTimer();
    });
  });

  if (heroStage) {
    setHeroScreenMorphState("bubbles");
    heroStage.addEventListener("mouseenter", function () { heroHovered = true; });
    heroStage.addEventListener("mouseleave", function () {
      heroHovered = false;
      stackCards.forEach(function (c) {
        c.style.removeProperty("--tilt-x");
        c.style.removeProperty("--tilt-y");
      });
    });
    heroStage.addEventListener("pointermove", function (e) {
      var rect = heroStage.getBoundingClientRect();
      var nx = (e.clientX - rect.left) / Math.max(rect.width, 1) - 0.5;
      var ny = (e.clientY - rect.top) / Math.max(rect.height, 1) - 0.5;
      var frontCard = heroStage.querySelector('.stack-card[data-pos="front"]');
      if (frontCard) {
        frontCard.style.setProperty("--tilt-y", (nx * 16).toFixed(2) + "deg");
        frontCard.style.setProperty("--tilt-x", (-ny * 14).toFixed(2) + "deg");
        frontCard.style.setProperty("--gx", Math.round((nx + 0.5) * 100) + "%");
        frontCard.style.setProperty("--gy", Math.round((ny + 0.5) * 100) + "%");
      }
    });
    startHeroCarouselTimer();
    startHeroMorphTimer();
  }

  /* --------------------------------------------------------------------------
     5. LIVE INTERACTIVE 1:1 SIMULATOR (iPhone Link v5.1.0)
     -------------------------------------------------------------------------- */
  var SIM_TEXTS = {
    id: {
      badgeMirror: "Mirroring",
      tbLocalSend: "LocalSend",
      tbSettings: "Pengaturan",
      shareSheetTitle: "Share Sheet - Tautan Disalin",
      shareSheetSub: "Tautan langsung dikirim ke clipboard Windows PC Anda.",
      demoCopyLinkBtn: "Simulasi Copy Link (IG / TikTok / Threads)",
      demoCopyPcBtn: "Simulasi Copy Teks & Gambar (PC ke iPhone)",
      secConn: "KONEKSI & MODE VIDEO",
      connUsb: "Kabel USB",
      autoConnectLbl: "Sambung Otomatis",
      themeDark: "Gelap Smoky",
      themeLight: "Terang Kristal",
      secDisplay: "TAMPILAN, AUTO-ROTATE & LIQUID GLASS",
      autoRotateLabel: "Putar Otomatis (Game & Video)",
      secCrop: "Potong Tepi (Atas / Bawah / Kiri / Kanan)",
      cropTop: "Atas",
      cropBottom: "Bawah",
      cropLeft: "Kiri",
      cropRight: "Kanan",
      saveCropBtn: "Simpan Crop",
      liquidGlassLbl: "Kaca Buram Liquid Glass",
      glassThicknessLbl: "Ketebalan Blur Kaca",
      secAudio: "AUDIO IPHONE KE PC (TANPA BLUETOOTH)",
      audioPcBtn: "Di PC Ini (Langsung)",
      audioPhoneBtn: "Hanya di iPhone",
      audioStatusDirect: "Audio Langsung Aktif (48 kHz - Tanpa Bluetooth)",
      volLabel: "Volume PC (Alt+M)",
      bufLabel: "Buffer Audio",
      lipSyncLabel: "Sinkronisasi Suara",
      btFallbackSummary: "Opsi Cadangan Bluetooth",
      btFallbackDesc: "Hanya diperlukan bila ingin memakai jalur Bluetooth secara manual.",
      btFallbackOff: "Jalur Bluetooth: Cadangan Nonaktif",
      secTrackpad: "KECEPATAN GESTUR TRACKPAD",
      trackpadBalanced: "Seimbang (1:1 Native)",
      saveTrackpadBtn: "Simpan Kecepatan",
      secClipboard: "UNIVERSAL CLIPBOARD & PINTASAN",
      clipSyncLbl: "Sinkronisasi Clipboard",
      clipStatusActive: "Universal Clipboard Aktif (Teks, Link & Gambar)",
      btnKb: "Tampilkan Keyboard Layar iPhone (Ctrl+K)",
      secUpdater: "PEMBARUAN & PRIVASI",
      updReady: "v5.1.0 (Terbaru)",
      btnCheckUpd: "Periksa Pembaruan",
      btnWipe: "Hapus Data Privasi",
      secDiag: "DIAGNOSTIK 5-TITIK",
      diagDriver: "Driver Apple",
      diagReady: "Siap Pakai",
      diagUsbSvc: "Layanan USB",
      diagActive: "Aktif",
      diagLocalConn: "Koneksi Lokal",
      diagNormal: "Normal",
      diagDevMode: "Mode Pengembang",
      diagCodec: "Codec Video",
      diagReady60: "Siap (60 FPS)",
      drawerSaweriaBtn: "Dukung Kreator di Saweria",
      drawerFooterCredit: "iPhone Link v5.1.0 by Kelvin Daniyar · GPL-3.0",
      lsTitle: "Kirim File (LocalSend)",
      lsSecPeers: "PERANGKAT DI WI-FI",
      lsRescanBtn: "Pindai Ulang",
      lsPeerReady: "iPhone 17 Pro · Siap Menerima",
      lsPeerSub: "Jaringan Wi-Fi Lokal · Terhubung Aman",
      lsSecTransfer: "KIRIM & TERIMA FILE DUA ARAH",
      lsDropTitle: "Tarik & Lepas File di Sini",
      lsDropSub: "Foto, video 4K, atau folder langsung ke iPhone",
      lsSendBtn: "Kirim File ke iPhone",
      lsRecvBtn: "Simulasi Terima dari iPhone",
      lsIncomingPrompt: "iPhone 17 Pro ingin mengirim Foto_Keluarga_HD.jpg (6.8 MB)",
      lsAcceptBtn: "Terima & Simpan",
      lsDeclineBtn: "Tolak",
      lsSecReceive: "PENERIMAAN & FOLDER SIMPAN",
      lsQuickSaveLbl: "Quick Save (Terima Otomatis)",
      lsPinToggleLbl: "PIN Keamanan Opsional",
      lsPinNote: "PIN pengirim aktif sebelum menerima file masuk.",
      lsSecHistory: "RIWAYAT TRANSFER SESI"
    },
    en: {
      badgeMirror: "Mirroring",
      tbLocalSend: "LocalSend",
      tbSettings: "Settings",
      shareSheetTitle: "Share Sheet - Link Copied",
      shareSheetSub: "The copied link landed automatically in your Windows clipboard.",
      demoCopyLinkBtn: "Simulate Copy Link (IG / TikTok / Threads)",
      demoCopyPcBtn: "Simulate Copy Text & Image (PC to iPhone)",
      secConn: "CONNECTION & VIDEO MODE",
      connUsb: "USB Cable",
      autoConnectLbl: "Auto Connect",
      themeDark: "Dark Smoky",
      themeLight: "Light Crystal",
      secDisplay: "DISPLAY, AUTO-ROTATE & LIQUID GLASS",
      autoRotateLabel: "Auto-Rotate (Games & Video)",
      secCrop: "Edge Crop (Top / Bottom / Left / Right)",
      cropTop: "Top",
      cropBottom: "Bottom",
      cropLeft: "Left",
      cropRight: "Right",
      saveCropBtn: "Save Crop",
      liquidGlassLbl: "Liquid Glass Backdrop",
      glassThicknessLbl: "Glass Blur Strength",
      secAudio: "IPHONE AUDIO TO PC (NO BLUETOOTH)",
      audioPcBtn: "On This PC (Direct)",
      audioPhoneBtn: "iPhone Only",
      audioStatusDirect: "Direct Audio Active (48 kHz - No Bluetooth)",
      volLabel: "PC Volume (Alt+M)",
      bufLabel: "Audio Buffer",
      lipSyncLabel: "Sound Sync",
      btFallbackSummary: "Bluetooth Fallback Option",
      btFallbackDesc: "Only needed if you prefer manual Bluetooth routing.",
      btFallbackOff: "Bluetooth Path: Standby Fallback",
      secTrackpad: "TRACKPAD GESTURE SPEED",
      trackpadBalanced: "Balanced (1:1 Native)",
      saveTrackpadBtn: "Save Speed",
      secClipboard: "UNIVERSAL CLIPBOARD & SHORTCUTS",
      clipSyncLbl: "Universal Clipboard Sync",
      clipStatusActive: "Universal Clipboard Active (Text, Links & Images)",
      btnKb: "Toggle iPhone On-Screen Keyboard (Ctrl+K)",
      secUpdater: "APP UPDATES & PRIVACY",
      updReady: "v5.1.0 (Latest)",
      btnCheckUpd: "Check for Updates",
      btnWipe: "Clear Privacy Data",
      secDiag: "5-POINT DIAGNOSTICS",
      diagDriver: "Apple Driver",
      diagReady: "Ready",
      diagUsbSvc: "USB Service",
      diagActive: "Active",
      diagLocalConn: "Local Link",
      diagNormal: "Normal",
      diagDevMode: "Developer Mode",
      diagCodec: "Video Codec",
      diagReady60: "Ready (60 FPS)",
      drawerSaweriaBtn: "Support Creator on Saweria",
      drawerFooterCredit: "iPhone Link v5.1.0 by Kelvin Daniyar · GPL-3.0",
      lsTitle: "Send Files (LocalSend)",
      lsSecPeers: "DEVICES ON WI-FI",
      lsRescanBtn: "Rescan",
      lsPeerReady: "iPhone 17 Pro · Ready to Receive",
      lsPeerSub: "Local Wi-Fi Network · Secure Transfer",
      lsSecTransfer: "TWO-WAY FILE TRANSFER",
      lsDropTitle: "Drag & Drop Files Here",
      lsDropSub: "Photos, 4K videos, or folders straight to iPhone",
      lsSendBtn: "Send File to iPhone",
      lsRecvBtn: "Simulate Receive from iPhone",
      lsIncomingPrompt: "iPhone 17 Pro wants to send Family_Photo_HD.jpg (6.8 MB)",
      lsAcceptBtn: "Accept & Save",
      lsDeclineBtn: "Decline",
      lsSecReceive: "RECEIVING & SAVE FOLDER",
      lsQuickSaveLbl: "Quick Save (Auto Accept)",
      lsPinToggleLbl: "Optional Transfer PIN",
      lsPinNote: "Sender PIN prompt active for incoming files.",
      lsSecHistory: "SESSION TRANSFER HISTORY"
    }
  };

  var SIM_CHIP_LABELS = {
    selectall: { id: "Ctrl+A (Pilih Semua)", en: "Ctrl+A (Select All)" },
    copy: { id: "Ctrl+C (Salin iOS)", en: "Ctrl+C (iOS Copy)" },
    paste: { id: "Ctrl+V (Tempel iOS)", en: "Ctrl+V (iOS Paste)" },
    cut: { id: "Ctrl+X (Potong)", en: "Ctrl+X (Cut)" },
    undo: { id: "Ctrl+Z (Urungkan)", en: "Ctrl+Z (Undo)" },
    kb: { id: "Ctrl+K (Keyboard)", en: "Ctrl+K (Keyboard)" },
    unlock: { id: "Alt+U (Buka Kunci)", en: "Alt+U (Unlock)" },
    lock: { id: "Alt+L (Kunci Layar)", en: "Alt+L (Lock)" },
    stealth: { id: "Alt+D (Redup 0%)", en: "Alt+D (Stealth)" },
    rotate: { id: "Alt+H (Putar Layar)", en: "Alt+H (Landscape)" },
    mute: { id: "Alt+M (Bisukan Audio)", en: "Alt+M (Mute)" },
    home: { id: "Ctrl+1 (Home)", en: "Ctrl+1 (Home)" },
    recent: { id: "Ctrl+2 (Recent)", en: "Ctrl+2 (Recent)" }
  };

  var SIM_SCREENS_CYCLE = ["home", "notes", "instagram", "youtube", "efootball"];

  var simState = {
    device: "iphone17",
    conn: "usb",
    theme: "dark",
    lang: "id",
    drawerMode: "settings",
    aspect: "auto",
    autoConnect: true,
    autoRotate: true,
    fullscreen: false,
    cropTop: 0,
    cropBottom: 0,
    cropLeft: 0,
    cropRight: 0,
    liquidGlass: true,
    glassBlur: 27,
    trackpadSpeed: 100,
    audioTarget: "pc",
    audioMuted: false,
    btFallback: false,
    volume: 85,
    bufferIdx: 1,
    lipsyncIdx: 1,
    clipboardSync: true,
    keyboardOpen: false,
    stealth: false,
    landscape: false,
    stopped: false,
    screen: "home",
    notesPasted: false,
    lsQuickSave: true,
    lsPinOn: false,
    lsBusy: false,
    lsHistory: [
      { name: "Catatan_Proyek.pdf", size: "2.4 MB", dir: "sent", time: "Baru saja" }
    ],
    sequoiaTimer: null,
    shareSheetTimer: null,
    lsTimer: null
  };

  var simWindowEl = document.getElementById("sim-app-window");
  var simBezelEl = document.getElementById("sim-bezel");
  var simScreenBodyEl = document.getElementById("sim-screen-body");
  var simReadoutEl = document.getElementById("sim-device-readout");
  var simBadgeMirrorEl = document.getElementById("sim-badge-mirror");
  var simStealthVeilEl = document.getElementById("sim-stealth-veil");
  var simSequoiaVeilEl = document.getElementById("sim-sequoia-veil");
  var simShareSheetEl = document.getElementById("sim-sharesheet-banner");
  var simShareSheetTitleEl = document.getElementById("sim-sharesheet-title");
  var simShareSheetSubEl = document.getElementById("sim-sharesheet-sub");
  var simKbEl = document.getElementById("sim-ios-kb");
  var simCropFrameEl = document.getElementById("sim-crop-frame");
  var simToastEl = document.getElementById("sim-toast");
  var simDrawerEl = document.getElementById("sim-drawer");
  var simDrawerSettingsEl = document.getElementById("sim-drawer-settings");
  var simDrawerLocalSendEl = document.getElementById("sim-drawer-localsend");
  var simToastTimer = null;

  var simBtnLocalSend = document.getElementById("sim-btn-localsend");
  var simBtnRotate = document.getElementById("sim-btn-rotate");
  var simRotateAutoBadge = document.getElementById("sim-rotate-auto-badge");
  var simBtnFullscreen = document.getElementById("sim-btn-fullscreen");
  var simBtnMute = document.getElementById("sim-btn-mute");
  var simBtnSettings = document.getElementById("sim-btn-settings");
  var simBtnMin = document.getElementById("sim-btn-min");
  var simBtnClose = document.getElementById("sim-btn-close");
  var simLsCloseBtn = document.getElementById("sim-ls-close");

  var simDemoCopyLinkBtn = document.getElementById("sim-demo-copy-link");
  var simDemoCopyPcBtn = document.getElementById("sim-demo-copy-pc");

  var simAutoConnectBtn = document.getElementById("sim-autoconnect-toggle");
  var simAutoRotateBtn = document.getElementById("sim-autorotate-toggle");
  var simCropTopEl = document.getElementById("sim-crop-top");
  var simCropBottomEl = document.getElementById("sim-crop-bottom");
  var simCropLeftEl = document.getElementById("sim-crop-left");
  var simCropRightEl = document.getElementById("sim-crop-right");
  var simCropValEl = document.getElementById("sim-crop-val");
  var simSaveCropBtn = document.getElementById("sim-save-crop");

  var simLiquidGlassBtn = document.getElementById("sim-liquid-glass-toggle");
  var simGlassSlider = document.getElementById("sim-glass-thickness");
  var simGlassValEl = document.getElementById("sim-glass-thick-val");

  var simAudioStatusPill = document.getElementById("sim-audio-status-pill");
  var simAudioStatusIco = document.getElementById("sim-audio-status-ico");
  var simAudioStatusTxt = document.getElementById("sim-audio-status-txt");
  var simVolSlider = document.getElementById("sim-vol-slider");
  var simVolValEl = document.getElementById("sim-vol-val");
  var simBufSlider = document.getElementById("sim-buf-slider");
  var simBufValEl = document.getElementById("sim-buf-val");
  var simLipSyncSlider = document.getElementById("sim-lipsync-slider");
  var simLipSyncValEl = document.getElementById("sim-lipsync-val");
  var simBtFallbackBtn = document.getElementById("sim-bt-fallback-toggle");

  var simTrackpadSlider = document.getElementById("sim-trackpad-speed");
  var simTrackpadVal = document.getElementById("sim-trackpad-val");
  var simTrackpadCurve = document.getElementById("sim-trackpad-curve");
  var simSaveTrackpadBtn = document.getElementById("sim-save-trackpad");

  var simClipboardToggleBtn = document.getElementById("sim-clipboard-sync-toggle");
  var simClipboardStatusPill = document.getElementById("sim-clipboard-status-pill");
  var simClipboardStatusIco = document.getElementById("sim-clipboard-status-ico");
  var simClipboardStatusTxt = document.getElementById("sim-clipboard-status-txt");
  var simKbBtn = document.getElementById("sim-btn-kb");

  var simCheckUpdBtn = document.getElementById("sim-btn-check-update");
  var simUpdStatusEl = document.getElementById("sim-upd-status");
  var simWipeBtn = document.getElementById("sim-btn-wipe");

  var simLsPeerStatusEl = document.getElementById("sim-ls-peer-status");
  var simLsRescanBtn = document.getElementById("sim-ls-rescan");
  var simLsDropzoneEl = document.getElementById("sim-ls-dropzone");
  var simLsSendBtn = document.getElementById("sim-ls-send-btn");
  var simLsRecvBtn = document.getElementById("sim-ls-recv-btn");
  var simLsProgWrapEl = document.getElementById("sim-ls-progress-wrap");
  var simLsProgLabelEl = document.getElementById("sim-ls-progress-label");
  var simLsProgPctEl = document.getElementById("sim-ls-progress-pct");
  var simLsProgFillEl = document.getElementById("sim-ls-progress-fill");
  var simLsProgMetaEl = document.getElementById("sim-ls-progress-meta");
  var simLsIncomingBoxEl = document.getElementById("sim-ls-incoming-box");
  var simLsIncomingFileEl = document.getElementById("sim-ls-incoming-file");
  var simLsAcceptBtn = document.getElementById("sim-ls-accept-btn");
  var simLsDeclineBtn = document.getElementById("sim-ls-decline-btn");
  var simLsQuickSaveBtn = document.getElementById("sim-ls-quicksave");
  var simLsPinToggleBtn = document.getElementById("sim-ls-pin-toggle");
  var simLsPinBoxEl = document.getElementById("sim-ls-pin-box");
  var simLsHistoryListEl = document.getElementById("sim-ls-history-list");

  function setSimDrawerMode(mode) {
    simState.drawerMode = (mode === "localsend" || mode === "settings") ? mode : "closed";
    if (!simWindowEl) return;
    var isOpen = simState.drawerMode !== "closed";
    simWindowEl.setAttribute("data-sim-drawer", isOpen ? "open" : "closed");
    simWindowEl.setAttribute("data-sim-drawer-mode", simState.drawerMode);

    if (simDrawerSettingsEl) {
      simDrawerSettingsEl.hidden = simState.drawerMode !== "settings";
    }
    if (simDrawerLocalSendEl) {
      simDrawerLocalSendEl.hidden = simState.drawerMode !== "localsend";
    }
    if (simBtnLocalSend) {
      simBtnLocalSend.classList.toggle("is-ls-active", simState.drawerMode === "localsend");
    }
    if (simBtnSettings) {
      simBtnSettings.classList.toggle("is-active", simState.drawerMode === "settings");
    }
  }

  function applySimLiquidGlass() {
    if (!simWindowEl) return;
    var isOn = !!simState.liquidGlass;
    var blurPx = isOn ? (simState.glassBlur + "px") : "0px";
    var filterCss = isOn ? ("blur(" + blurPx + ") saturate(185%)") : "none";
    simWindowEl.setAttribute("data-liquid-glass", isOn ? "on" : "off");
    simWindowEl.style.setProperty("--sim-glass-blur", blurPx);
    simWindowEl.style.backdropFilter = filterCss;
    simWindowEl.style.webkitBackdropFilter = filterCss;
    if (simDrawerEl) {
      simDrawerEl.style.backdropFilter = filterCss;
      simDrawerEl.style.webkitBackdropFilter = filterCss;
    }
    if (simLiquidGlassBtn) {
      simLiquidGlassBtn.textContent = isOn ? "ON" : "OFF";
      simLiquidGlassBtn.classList.toggle("is-active", isOn);
    }
    if (simGlassValEl) {
      simGlassValEl.textContent = simState.glassBlur + " px";
    }
  }

  function updateTrackpadReadout() {
    var spd = Math.max(30, Math.min(200, Number(simState.trackpadSpeed) || 100));
    simState.trackpadSpeed = spd;
    if (simTrackpadSlider) simTrackpadSlider.value = String(spd);
    if (simTrackpadVal) simTrackpadVal.textContent = spd + "%";
    if (simTrackpadCurve) {
      var isEn = simState.lang === "en";
      simTrackpadCurve.className = "sim-trackpad-badge";
      if (spd <= 65) {
        simTrackpadCurve.classList.add("is-brake");
        simTrackpadCurve.textContent = isEn ? "Precision · Smooth Stop" : "Presisi · Rem Halus";
      } else if (spd <= 125) {
        simTrackpadCurve.textContent = isEn ? "Balanced (1:1 Native)" : "Seimbang (1:1 Native)";
      } else {
        simTrackpadCurve.classList.add("is-fast");
        simTrackpadCurve.textContent = isEn ? "Fast Scroll Boost" : "Cepat (Fast Boost)";
      }
    }
  }

  function syncAudioControls() {
    var isEn = simState.lang === "en";
    var isPc = simState.audioTarget === "pc";
    var isActive = isPc && !simState.audioMuted;

    if (simBtnMute) {
      simBtnMute.innerHTML = isActive ? SVG_VOL_ON : SVG_VOL_OFF;
      simBtnMute.classList.toggle("is-muted", !isActive);
      simBtnMute.classList.toggle("is-active", isActive);
    }

    if (simAudioStatusPill && simAudioStatusTxt && simAudioStatusIco) {
      simAudioStatusPill.classList.remove("is-ok", "is-muted", "is-warn");
      if (!isPc) {
        simAudioStatusPill.classList.add("is-warn");
        simAudioStatusIco.innerHTML = SVG_WARN_12;
        simAudioStatusTxt.textContent = isEn
          ? "Sound stays on iPhone physical speakers"
          : "Suara diputar hanya di speaker fisik iPhone";
      } else if (simState.audioMuted) {
        simAudioStatusPill.classList.add("is-muted");
        simAudioStatusIco.innerHTML = SVG_VOL_OFF;
        simAudioStatusTxt.textContent = isEn
          ? "PC audio muted cleanly (Alt+M)"
          : "Suara PC dibisukan (Alt+M)";
      } else if (simState.btFallback) {
        simAudioStatusPill.classList.add("is-ok");
        simAudioStatusIco.innerHTML = SVG_CHECK_12;
        simAudioStatusTxt.textContent = isEn
          ? "Bluetooth Backup Active (Manual Mode)"
          : "Jalur Cadangan Bluetooth Aktif";
      } else {
        simAudioStatusPill.classList.add("is-ok");
        simAudioStatusIco.innerHTML = SVG_CHECK_12;
        simAudioStatusTxt.textContent = isEn
          ? "Direct Audio Active (48 kHz - No Bluetooth)"
          : "Audio Langsung Aktif (48 kHz - Tanpa Bluetooth)";
      }
    }

    if (simBtFallbackBtn) {
      simBtFallbackBtn.classList.toggle("is-active", simState.btFallback);
      simBtFallbackBtn.textContent = simState.btFallback
        ? (isEn ? "Bluetooth Path: Manual ON" : "Jalur Bluetooth: Manual AKTIF")
        : (isEn ? "Bluetooth Path: Standby Fallback" : "Jalur Bluetooth: Cadangan Nonaktif");
    }

    var bufLabelsId = ["Responsif", "Normal", "Stabil"];
    var bufLabelsEn = ["Low", "Normal", "Smooth"];
    var syncLabelsId = ["Rendah", "Sinkron", "Ketat"];
    var syncLabelsEn = ["Relaxed", "Synced", "Tight"];
    if (simBufValEl) {
      simBufValEl.textContent = (isEn ? bufLabelsEn : bufLabelsId)[simState.bufferIdx] || "Normal";
    }
    if (simLipSyncValEl) {
      simLipSyncValEl.textContent = (isEn ? syncLabelsEn : syncLabelsId)[simState.lipsyncIdx] || "Normal";
    }
    if (simVolValEl) {
      simVolValEl.textContent = simState.volume + "%";
    }
  }

  function syncClipboardStatus() {
    var isEn = simState.lang === "en";
    if (simClipboardToggleBtn) {
      simClipboardToggleBtn.textContent = simState.clipboardSync ? "ON" : "OFF";
      simClipboardToggleBtn.classList.toggle("is-active", simState.clipboardSync);
    }
    if (simClipboardStatusPill && simClipboardStatusTxt && simClipboardStatusIco) {
      simClipboardStatusPill.classList.remove("is-ok", "is-warn");
      if (simState.clipboardSync) {
        simClipboardStatusPill.classList.add("is-ok");
        simClipboardStatusIco.innerHTML = SVG_CHECK_12;
        simClipboardStatusTxt.textContent = isEn
          ? "Universal Clipboard Active (Text, Links & Images)"
          : "Universal Clipboard Aktif (Teks, Link & Gambar)";
      } else {
        simClipboardStatusPill.classList.add("is-warn");
        simClipboardStatusIco.innerHTML = SVG_WARN_12;
        simClipboardStatusTxt.textContent = isEn
          ? "Universal Clipboard paused by user"
          : "Universal Clipboard dijeda sementara";
      }
    }
  }

  function getActiveDeviceName() {
    if (simState.device === "iphone11") return "iPhone 11 Pro Max";
    if (simState.device === "ipad") return "iPad Pro (4:3)";
    return "iPhone 17 Pro";
  }

  function triggerSmoothTransition(connMode, onDone) {
    if (!simSequoiaVeilEl) {
      if (typeof onDone === "function") onDone();
      return;
    }
    clearTimeout(simState.sequoiaTimer);
    var isEn = simState.lang === "en";
    var devName = getActiveDeviceName();
    if (connMode === "airplay") {
      var instr = isEn
        ? "Open Control Center on iPhone -> Screen Mirroring -> select 'iPhone Link'"
        : "Buka Pusat Kontrol di iPhone -> Pencerminan Layar -> pilih 'iPhone Link'";
      simSequoiaVeilEl.innerHTML =
        '<div class="sim-sequoia-instruction">' + instr + "</div>" +
        '<div class="sim-sequoia-model">' + devName + "</div>";
    } else {
      var kicker = isEn ? "Connecting to" : "Menyambungkan ke";
      simSequoiaVeilEl.innerHTML =
        '<div class="sim-sequoia-kicker">' + kicker + "</div>" +
        '<div class="sim-sequoia-model">' + devName + "</div>";
    }
    simSequoiaVeilEl.classList.add("is-active");
    simState.sequoiaTimer = setTimeout(function () {
      simSequoiaVeilEl.classList.remove("is-active");
      if (typeof onDone === "function") onDone();
    }, 520);
  }

  function showSimToast(msg) {
    if (!simToastEl) return;
    simToastEl.textContent = msg;
    simToastEl.classList.add("show");
    clearTimeout(simToastTimer);
    simToastTimer = setTimeout(function () {
      simToastEl.classList.remove("show");
    }, 2600);
  }

  function renderLocalSendHistory() {
    if (!simLsHistoryListEl) return;
    var isEn = simState.lang === "en";
    simLsHistoryListEl.innerHTML = simState.lsHistory.map(function (item) {
      var badgeCls = item.dir === "recv" ? "is-recv" : "is-sent";
      var badgeTxt = item.dir === "recv" ? (isEn ? "Received" : "Diterima") : (isEn ? "Sent" : "Terkirim");
      var timeTxt = item.timeEn && isEn ? item.timeEn : item.time;
      return '<div class="sim-ls-history-item">' +
        '<div style="min-width:0;flex:1;">' +
          '<div style="font-weight:650;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">' + item.name + '</div>' +
          '<div style="font-size:0.63rem;color:var(--sim-muted);">' + item.size + ' · ' + timeTxt + '</div>' +
        '</div>' +
        '<span class="sim-ls-dir-badge ' + badgeCls + '">' + badgeTxt + '</span>' +
      '</div>';
    }).join("");
  }

  function applySimDrawerTranslations() {
    var dict = SIM_TEXTS[simState.lang] || SIM_TEXTS.id;
    document.querySelectorAll("[data-sim-txt]").forEach(function (el) {
      var k = el.getAttribute("data-sim-txt");
      if (dict[k]) el.textContent = dict[k];
    });
    document.querySelectorAll(".sim-chip-btn[data-sim-chip]").forEach(function (btn) {
      var ck = btn.getAttribute("data-sim-chip");
      if (SIM_CHIP_LABELS[ck]) {
        btn.textContent = SIM_CHIP_LABELS[ck][simState.lang] || SIM_CHIP_LABELS[ck].id;
      }
    });
    if (simWindowEl) simWindowEl.setAttribute("data-sim-lang", simState.lang);
    updateTrackpadReadout();
    syncAudioControls();
    syncClipboardStatus();
    applySimLiquidGlass();
    renderLocalSendHistory();
  }

  function renderSimViewport() {
    if (!simScreenBodyEl || !simBezelEl || !simWindowEl) return;

    simWindowEl.setAttribute("data-sim-theme", simState.theme);
    simWindowEl.classList.toggle("is-sim-fullscreen", !!simState.fullscreen);
    if (simBtnFullscreen) {
      simBtnFullscreen.classList.toggle("is-active", !!simState.fullscreen);
    }
    if (simRotateAutoBadge) {
      simRotateAutoBadge.hidden = !simState.autoRotate;
    }

    var isLandscape = simState.landscape || simState.device === "gaming" || simState.screen === "efootball" || (simState.autoRotate && simState.screen === "youtube");
    var isIpad = !isLandscape && (simState.device === "ipad" || simState.aspect === "ipad");

    simBezelEl.className = "sim-bezel";
    if (isLandscape) {
      simBezelEl.classList.add("mode-landscape");
    } else if (isIpad) {
      simBezelEl.classList.add("mode-ipad");
    } else if (simState.device === "iphone11") {
      simBezelEl.classList.add("mode-iphone11");
    }

    if (simCropFrameEl) {
      var padT = Math.round(simState.cropTop * 0.4) + "px";
      var padR = Math.round(simState.cropRight * 0.4) + "px";
      var padB = Math.round(simState.cropBottom * 0.4) + "px";
      var padL = Math.round(simState.cropLeft * 0.4) + "px";
      simCropFrameEl.style.padding = padT + " " + padR + " " + padB + " " + padL;
    }
    if (simCropValEl) {
      simCropValEl.textContent = simState.cropTop + " / " + simState.cropBottom + " / " + simState.cropLeft + " / " + simState.cropRight + " px";
    }
    if (simStealthVeilEl) {
      simStealthVeilEl.classList.toggle("is-active", simState.stealth);
    }
    if (simKbEl) {
      simKbEl.classList.toggle("is-open", simState.keyboardOpen && !simState.stopped);
    }

    var devLabel = "iPhone 17 Pro";
    if (simState.device === "iphone11") devLabel = "iPhone 11 Pro Max";
    if (isIpad) devLabel = "iPad Pro 4:3";
    if (isLandscape) devLabel = "eFootball 2027 (270 deg)";
    var connLabel = simState.conn === "wifi"
      ? "Wi-Fi 60fps"
      : (simState.conn === "airplay" ? "AirPlay HD" : "USB 60fps");
    if (simReadoutEl) simReadoutEl.textContent = devLabel + " - " + connLabel + " (v5.1.0)";

    var isEn = simState.lang === "en";
    if (simBadgeMirrorEl) {
      if (simState.stopped) {
        simBadgeMirrorEl.textContent = isEn ? "Ready" : "Siap";
      } else if (simState.conn === "airplay") {
        simBadgeMirrorEl.textContent = "AirPlay";
      } else {
        simBadgeMirrorEl.textContent = "Mirroring";
      }
    }

    if (simState.stopped) {
      var devSub = simState.conn === "wifi"
        ? (isEn ? "Local Wi-Fi · 60fps" : "Wi-Fi Lokal · 60fps")
        : (simState.conn === "airplay" ? "AirPlay HD · iOS 17-27" : "USB Connected · Direct Audio Ready");
      simScreenBodyEl.innerHTML =
        '<div class="sim-launchpad-wrap">' +
        '<img src="logo.svg" alt="iPhone Link" width="38" height="38" style="border-radius:10px;">' +
        '<strong style="font-size:0.86rem;">' + getActiveDeviceName() + (isEn ? " ready" : " siap") + "</strong>" +
        '<span style="font-size:0.70rem;opacity:0.78;">' + (isEn ? "Pure Native Rust · Click Start." : "Pure Native Rust · Tekan Mulai.") + "</span>" +
        '<div class="sim-launchpad-device">' +
          '<span class="sim-launchpad-dot"></span>' +
          '<div style="flex:1;min-width:0;">' +
            '<div style="font-size:0.72rem;font-weight:700;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">' + getActiveDeviceName() + "</div>" +
            '<div style="font-size:0.62rem;opacity:0.78;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">' + devSub + "</div>" +
          "</div>" +
        "</div>" +
        '<div class="sim-launchpad-transport" role="group">' +
          '<button type="button" class="sim-launchpad-pill' + (simState.conn === "usb" ? " is-active" : "") + '" data-sim-lp-conn="usb">' + (isEn ? "USB" : "Kabel") + "</button>" +
          '<button type="button" class="sim-launchpad-pill' + (simState.conn === "wifi" ? " is-active" : "") + '" data-sim-lp-conn="wifi">Wi-Fi</button>' +
          '<button type="button" class="sim-launchpad-pill' + (simState.conn === "airplay" ? " is-active" : "") + '" data-sim-lp-conn="airplay">AirPlay</button>' +
        "</div>" +
        '<button type="button" class="sim-launchpad-start-pill" id="sim-launchpad-start">' +
        (isEn ? "Start mirroring" : "Mulai mirroring") + "</button></div>";
      document.querySelectorAll("[data-sim-lp-conn]").forEach(function (cBtn) {
        cBtn.addEventListener("click", function () {
          var nextC = cBtn.getAttribute("data-sim-lp-conn");
          if (nextC) syncSimConnection(nextC, false);
        });
      });
      var lpBtn = document.getElementById("sim-launchpad-start");
      if (lpBtn) {
        lpBtn.addEventListener("click", function () {
          simState.stopped = false;
          simState.screen = "home";
          renderSimViewport();
          triggerSmoothTransition(simState.conn, function () {
            showSimToast(isEn ? "Mirroring + Direct 48 kHz Audio Active" : "Mirroring + Audio Langsung 48 kHz Aktif");
          });
        });
      }
      return;
    }

    if (simState.screen === "lockscreen") {
      simScreenBodyEl.innerHTML =
        '<div class="sim-subscreen" style="align-items:center;justify-content:center;text-align:center;background:linear-gradient(160deg,#09090B,#111827);">' +
        '<div style="font-size:0.72rem;opacity:0.8;">09:41</div>' +
        '<div style="font-size:2.1rem;font-weight:800;letter-spacing:-0.03em;">iOS Lock</div>' +
        '<div style="font-size:0.73rem;color:#A1A1AA;">' + (isEn ? "Screen locked cleanly" : "Layar iPhone terkunci") + "</div>" +
        '<div id="sim-lock-dots" style="font-family:var(--font-mono);font-size:1rem;letter-spacing:0.25em;margin:8px 0;">o o o o o o</div>' +
        '<button type="button" class="sim-act-btn is-active" id="sim-quick-unlock" style="justify-content:center;">' + (isEn ? "Unlock Screen" : "Buka Kunci") + "</button>" +
        "</div>";
      var quBtn = document.getElementById("sim-quick-unlock");
      if (quBtn) quBtn.addEventListener("click", triggerSimUnlock);
      return;
    }

    if (simState.screen === "notes") {
      var noteExtra = simState.notesPasted
        ? '<div style="margin-top:8px;padding:8px;border-radius:10px;background:rgba(41,151,255,0.16);border:1px solid rgba(41,151,255,0.42);">' +
            '<div style="font-weight:700;color:#60A5FA;font-size:0.71rem;">' + (isEn ? "Synced from PC Clipboard" : "Masuk dari Clipboard PC") + '</div>' +
            '<div style="font-size:0.68rem;margin-top:3px;color:#E2E8F0;">' + (isEn ? "Text & photo ready to paste in iPhone!" : "Teks & gambar dari PC siap ditempel di iPhone.") + '</div>' +
          '</div>'
        : "";
      simScreenBodyEl.innerHTML =
        '<div class="sim-subscreen">' +
        '<div style="display:flex;justify-content:space-between;align-items:center;">' +
        '<strong style="font-size:0.8rem;">Apple Notes</strong>' +
        '<button type="button" class="sim-qnav-btn" data-open-screen="home" style="padding:3px 8px;font-size:0.68rem;">Home</button></div>' +
        '<div class="sim-notes-box">' +
        "<strong>" + (isEn ? "iPhone Link 5.1 Universal Clipboard" : "Universal Clipboard iPhone Link 5.1") + "</strong>" +
        '<p style="margin:6px 0;">' + (isEn ? "Copy text or images on Windows and paste directly on iPhone without extra apps." : "Salin teks atau gambar dari PC lalu tempel langsung di iPhone tanpa aplikasi tambahan.") + "</p>" +
        noteExtra +
        "</div></div>";
      bindScreenButtons();
      return;
    }

    if (simState.screen === "instagram") {
      simScreenBodyEl.innerHTML =
        '<div class="sim-subscreen" style="background:linear-gradient(160deg,#18181B,#0F172A);">' +
        '<div style="display:flex;justify-content:space-between;align-items:center;">' +
        '<strong style="font-size:0.8rem;">Instagram</strong>' +
        '<button type="button" class="sim-qnav-btn" data-open-screen="home" style="padding:3px 8px;font-size:0.68rem;">Home</button></div>' +
        '<div style="flex:1;border-radius:12px;background:rgba(255,255,255,0.06);border:1px solid rgba(255,255,255,0.1);display:flex;flex-direction:column;justify-content:flex-end;padding:12px;">' +
        '<div style="font-size:0.78rem;font-weight:750;">@kelvin.daniyar</div>' +
        '<div style="font-size:0.7rem;color:#D4D4D8;">' + (isEn ? "Tap Copy Link -> automatically ready on Windows Ctrl+V" : "Ketuk Salin Tautan -> otomatis siap ditempel dengan Ctrl+V di PC") + "</div>" +
        "</div></div>";
      bindScreenButtons();
      return;
    }

    if (simState.screen === "efootball") {
      simScreenBodyEl.innerHTML =
        '<div class="sim-subscreen" style="background:linear-gradient(180deg,#064E3B,#047857);">' +
        '<div style="display:flex;justify-content:space-between;font-size:0.74rem;font-weight:750;">' +
        "<span>eFootball 2027 (270 deg Auto-Rotate)</span>" +
        '<button type="button" class="sim-qnav-btn" data-open-screen="home" style="padding:2px 8px;font-size:0.66rem;">Exit</button></div>' +
        '<div class="mini-pitch" style="flex:1;">' +
        '<span style="position:relative;z-index:2;font-weight:800;font-size:0.86rem;background:rgba(9,9,11,0.68);padding:4px 14px;border-radius:999px;">HOME 3 - 1 AWAY | 48 kHz AUDIO</span>' +
        "</div></div>";
      bindScreenButtons();
      return;
    }

    if (simState.screen === "youtube") {
      simScreenBodyEl.innerHTML =
        '<div class="sim-subscreen" style="background:#09090B;">' +
        '<div style="display:flex;justify-content:space-between;align-items:center;">' +
        '<strong style="font-size:0.78rem;">YouTube</strong>' +
        '<button type="button" class="sim-qnav-btn" data-open-screen="home" style="padding:2px 8px;font-size:0.66rem;">Home</button></div>' +
        '<div style="flex:1;border-radius:12px;background:linear-gradient(135deg,#DC2626,#18181B);display:flex;align-items:center;justify-content:center;color:#FFFFFF;">' +
        '<svg class="ui-icon ico-lg" style="width:28px;height:28px;" viewBox="0 0 24 24"><polygon points="6 3 20 12 6 21 6 3"/></svg></div>' +
        '<div style="height:5px;border-radius:999px;background:rgba(255,255,255,0.2);overflow:hidden;"><div style="width:62%;height:100%;background:#EF4444;"></div></div>' +
        "</div>";
      bindScreenButtons();
      return;
    }

    if (simState.screen === "control") {
      var audioDesc = (simState.audioTarget === "pc" && !simState.audioMuted)
        ? "Windows PC (" + simState.volume + "% · " + (simState.btFallback ? "BT Backup" : "48 kHz Direct") + ")"
        : (simState.audioMuted ? "Muted (Alt+M)" : "iPhone Speakers");
      simScreenBodyEl.innerHTML =
        '<div class="sim-subscreen" style="justify-content:space-between;">' +
        '<div style="display:flex;justify-content:space-between;align-items:center;"><strong style="font-size:0.78rem;">Control Center</strong><button type="button" class="sim-qnav-btn" data-open-screen="home" style="padding:2px 8px;font-size:0.66rem;">Close</button></div>' +
        '<div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;flex:1;margin-top:6px;">' +
        '<div style="border-radius:14px;background:rgba(41,151,255,0.16);border:1px solid rgba(41,151,255,0.28);padding:10px;font-size:0.7rem;"><strong>Connection</strong><div>' + connLabel + "</div></div>" +
        '<div style="border-radius:14px;background:rgba(16,185,129,0.16);border:1px solid rgba(16,185,129,0.28);padding:10px;font-size:0.7rem;"><strong>Audio</strong><div>' + audioDesc + "</div></div>" +
        "</div></div>";
      bindScreenButtons();
      return;
    }

    if (simState.screen === "recents") {
      simScreenBodyEl.innerHTML =
        '<div class="sim-subscreen">' +
        '<div style="display:flex;justify-content:space-between;align-items:center;"><strong style="font-size:0.78rem;">App Switcher (Ctrl+2)</strong><button type="button" class="sim-qnav-btn" data-open-screen="home" style="padding:2px 8px;font-size:0.66rem;">Home</button></div>' +
        '<div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;flex:1;margin-top:6px;">' +
        '<button type="button" class="sim-act-btn" data-open-screen="notes">Apple Notes</button>' +
        '<button type="button" class="sim-act-btn" data-open-screen="instagram">Instagram</button>' +
        '<button type="button" class="sim-act-btn" data-open-screen="efootball">eFootball 2027</button>' +
        '<button type="button" class="sim-act-btn" data-open-screen="youtube">YouTube</button>' +
        "</div></div>";
      bindScreenButtons();
      return;
    }

    var tilesHtml =
      tileMarkup("notes", "Notes", "linear-gradient(180deg,#F59E0B,#D97706)", "notes", true) +
      tileMarkup("instagram", "Instagram", "linear-gradient(135deg,#F97316,#EA580C)", "instagram", true) +
      tileMarkup("efootball", "eFootball", "linear-gradient(180deg,#10B981,#059669)", "efootball", true) +
      tileMarkup("youtube", "YouTube", "linear-gradient(180deg,#EF4444,#DC2626)", "youtube", true) +
      tileMarkup("control", "Controls", "linear-gradient(180deg,#3F3F46,#27272A)", "control", false) +
      tileMarkup("recents", "Switcher", "linear-gradient(180deg,#2997FF,#0071E3)", "recents", false) +
      tileMarkup("lockscreen", "Lock", "linear-gradient(180deg,#27272A,#18181B)", "lockscreen", false) +
      tileMarkup("home", "Safari", "linear-gradient(180deg,#38BDF8,#0284C7)", "safari", false) +
      tileMarkup("home", "Photos", "linear-gradient(180deg,#0EA5E9,#0369A1)", "photos", false) +
      tileMarkup("home", "Calendar", "#FAFAFA", "calendar", false) +
      tileMarkup("home", "Clock", "#18181B", "clock", false) +
      tileMarkup("home", "Files", "linear-gradient(180deg,#0071E3,#005BB5)", "files", false);

    simScreenBodyEl.innerHTML =
      '<div class="sim-app-grid">' + tilesHtml + "</div>" +
      '<div class="sim-dock">' +
      dockBtn("notes", "linear-gradient(180deg,#F59E0B,#D97706)", "notes") +
      dockBtn("instagram", "linear-gradient(135deg,#F97316,#EA580C)", "instagram") +
      dockBtn("efootball", "linear-gradient(180deg,#10B981,#059669)", "efootball") +
      dockBtn("control", "linear-gradient(180deg,#3F3F46,#27272A)", "control") +
      "</div>";

    bindScreenButtons();
  }

  function tileMarkup(target, label, bg, iconKey, hl) {
    var txtColor = bg === "#FAFAFA" ? "#1D1D1F" : "#FFFFFF";
    var svg = APP_SVGS[iconKey] || APP_SVGS.notes;
    return '<button type="button" class="sim-app-tile' + (hl ? " highlight-demo" : "") + '" data-open-screen="' + target + '">' +
      '<span class="tile-icon" style="background:' + bg + ";color:" + txtColor + ';">' + svg + "</span>" +
      '<span class="tile-name">' + label + "</span></button>";
  }

  function dockBtn(target, bg, iconKey) {
    var svg = APP_SVGS[iconKey] || APP_SVGS.notes;
    return '<button type="button" class="sim-app-tile" data-open-screen="' + target + '" aria-label="' + target + '">' +
      '<span class="tile-icon" style="width:36px;height:36px;background:' + bg + ';color:#FFFFFF;">' + svg + "</span></button>";
  }

  function bindScreenButtons() {
    if (!simScreenBodyEl) return;
    simScreenBodyEl.querySelectorAll("[data-open-screen]").forEach(function (btn) {
      btn.addEventListener("click", function () {
        var nextScreen = btn.getAttribute("data-open-screen");
        if (nextScreen === "efootball") {
          simState.landscape = true;
        } else if (nextScreen === "home") {
          simState.landscape = false;
        }
        simState.screen = nextScreen;
        renderSimViewport();
      });
    });
  }

  function triggerSimUnlock() {
    var dots = document.getElementById("sim-lock-dots");
    if (dots) dots.textContent = "* * * * * *";
    setTimeout(function () {
      simState.screen = "home";
      renderSimViewport();
      showSimToast(simState.lang === "en" ? "Unlocked via PIN" : "Layar iPhone terbuka via PIN");
    }, 320);
  }

  function setActiveInGroup(attrName, activeVal) {
    document.querySelectorAll("[" + attrName + "]").forEach(function (btn) {
      btn.classList.toggle("is-active", btn.getAttribute(attrName) === activeVal);
    });
  }

  document.querySelectorAll("[data-sim-device]").forEach(function (btn) {
    btn.addEventListener("click", function () {
      var dev = btn.getAttribute("data-sim-device");
      simState.device = dev;
      simState.stopped = false;
      simState.landscape = (dev === "gaming");
      simState.screen = dev === "gaming" ? "efootball" : "home";
      setActiveInGroup("data-sim-device", dev);
      if (dev === "ipad") {
        setActiveInGroup("data-sim-aspect", "ipad");
        simState.aspect = "ipad";
      } else {
        setActiveInGroup("data-sim-aspect", "auto");
        simState.aspect = "auto";
      }
      renderSimViewport();
    });
  });

  function syncSimConnection(conn, playReveal) {
    simState.conn = conn;
    setActiveInGroup("data-sim-conn", conn);
    setActiveInGroup("data-sim-conn-drawer", conn);
    setActiveInGroup("data-sim-lp-conn", conn);
    renderSimViewport();
    if (playReveal && !simState.stopped) {
      triggerSmoothTransition(conn);
    }
  }

  document.querySelectorAll("[data-sim-conn]").forEach(function (btn) {
    btn.addEventListener("click", function () {
      var conn = btn.getAttribute("data-sim-conn");
      syncSimConnection(conn, true);
      showSimToast((simState.lang === "en" ? "Connection: " : "Koneksi: ") + conn.toUpperCase());
    });
  });

  document.querySelectorAll("[data-sim-conn-drawer]").forEach(function (btn) {
    btn.addEventListener("click", function () {
      var conn = btn.getAttribute("data-sim-conn-drawer");
      syncSimConnection(conn, true);
      showSimToast((simState.lang === "en" ? "Connection: " : "Koneksi: ") + conn.toUpperCase());
    });
  });

  // Top Bar Interactions (1:1 Slint Order)
  if (simBtnLocalSend) {
    simBtnLocalSend.addEventListener("click", function () {
      setSimDrawerMode(simState.drawerMode === "localsend" ? "closed" : "localsend");
    });
  }
  if (simBtnSettings) {
    simBtnSettings.addEventListener("click", function () {
      setSimDrawerMode(simState.drawerMode === "settings" ? "closed" : "settings");
    });
  }
  if (simLsCloseBtn) {
    simLsCloseBtn.addEventListener("click", function () {
      setSimDrawerMode("closed");
    });
  }
  if (simBtnRotate) {
    simBtnRotate.addEventListener("click", function () {
      simState.landscape = !simState.landscape;
      renderSimViewport();
      showSimToast(simState.landscape ? "Landscape 270 deg (Alt+H)" : "Portrait 0 deg (Alt+H)");
    });
  }
  if (simBtnFullscreen) {
    simBtnFullscreen.addEventListener("click", function () {
      simState.fullscreen = !simState.fullscreen;
      renderSimViewport();
      showSimToast(simState.lang === "en"
        ? (simState.fullscreen ? "Fullscreen Framing Active (F11)" : "Exited Fullscreen")
        : (simState.fullscreen ? "Mode Layar Penuh Aktif (F11)" : "Keluar Layar Penuh"));
    });
  }
  if (simBtnMute) {
    simBtnMute.addEventListener("click", function () {
      simState.audioMuted = !simState.audioMuted;
      syncAudioControls();
      renderSimViewport();
      showSimToast(simState.lang === "en"
        ? (simState.audioMuted ? "PC Audio Muted (Alt+M)" : "Direct 48 kHz PC Audio Active (Alt+M)")
        : (simState.audioMuted ? "Suara PC Dibisukan (Alt+M)" : "Suara Langsung 48 kHz Aktif (Alt+M)"));
    });
  }
  if (simBtnMin) {
    simBtnMin.addEventListener("click", function () {
      showSimToast(simState.lang === "en" ? "Minimized cleanly to Windows System Tray" : "Diperkecil rapi ke Windows System Tray");
    });
  }
  if (simBtnClose) {
    simBtnClose.addEventListener("click", function () {
      simState.stopped = true;
      simState.stealth = false;
      simState.keyboardOpen = false;
      renderSimViewport();
      showSimToast(simState.lang === "en" ? "Session ended -> Ready screen" : "Sesi diakhiri -> Tampilan Siap");
    });
  }

  // Stage Quick Nav Bar
  document.querySelectorAll("[data-qnav]").forEach(function (btn) {
    btn.addEventListener("click", function () {
      var act = btn.getAttribute("data-qnav");
      simState.stopped = false;
      if (act === "home") {
        simState.screen = "home";
        simState.landscape = false;
      } else if (act === "recent") {
        simState.screen = "recents";
      } else {
        var idx = SIM_SCREENS_CYCLE.indexOf(simState.screen);
        if (idx < 0) idx = 0;
        var nextIdx = act === "next"
          ? (idx + 1) % SIM_SCREENS_CYCLE.length
          : (idx - 1 + SIM_SCREENS_CYCLE.length) % SIM_SCREENS_CYCLE.length;
        simState.screen = SIM_SCREENS_CYCLE[nextIdx];
        simState.landscape = simState.screen === "efootball";
      }
      renderSimViewport();
    });
  });

  // Universal Clipboard Quick Stage Demo Buttons
  function triggerCopyLinkDemo() {
    var isEn = simState.lang === "en";
    simState.stopped = false;
    simState.landscape = false;
    simState.screen = "instagram";
    renderSimViewport();
    if (simShareSheetEl) {
      if (simShareSheetTitleEl) {
        simShareSheetTitleEl.textContent = isEn ? "Share Sheet - Link Copied" : "Share Sheet - Tautan Disalin";
      }
      if (simShareSheetSubEl) {
        simShareSheetSubEl.textContent = isEn
          ? "Copied link synced straight to Windows clipboard."
          : "Tautan langsung dikirim ke clipboard Windows PC Anda.";
      }
      simShareSheetEl.classList.add("is-visible");
      clearTimeout(simState.shareSheetTimer);
      simState.shareSheetTimer = setTimeout(function () {
        if (simShareSheetEl) simShareSheetEl.classList.remove("is-visible");
      }, 2400);
    }
    showSimToast(isEn
      ? "iPhone link added automatically to Windows clipboard. Ready for Ctrl+V."
      : "Tautan iPhone otomatis masuk ke clipboard Windows. Siap tekan Ctrl+V.");
  }

  function triggerCopyPcDemo() {
    var isEn = simState.lang === "en";
    simState.stopped = false;
    simState.landscape = false;
    simState.notesPasted = true;
    simState.screen = "notes";
    if (simShareSheetEl) simShareSheetEl.classList.remove("is-visible");
    renderSimViewport();
    showSimToast(isEn
      ? "Text & image from PC are ready to paste on iPhone."
      : "Teks & gambar dari PC siap ditempel di iPhone.");
  }

  if (simDemoCopyLinkBtn) simDemoCopyLinkBtn.addEventListener("click", triggerCopyLinkDemo);
  if (simDemoCopyPcBtn) simDemoCopyPcBtn.addEventListener("click", triggerCopyPcDemo);

  // Settings Drawer: Connection & Video Mode
  if (simAutoConnectBtn) {
    simAutoConnectBtn.addEventListener("click", function () {
      simState.autoConnect = !simState.autoConnect;
      simAutoConnectBtn.textContent = simState.autoConnect ? "ON" : "OFF";
      simAutoConnectBtn.classList.toggle("is-active", simState.autoConnect);
    });
  }
  document.querySelectorAll("[data-sim-theme-btn]").forEach(function (btn) {
    btn.addEventListener("click", function () {
      simState.theme = btn.getAttribute("data-sim-theme-btn");
      setActiveInGroup("data-sim-theme-btn", simState.theme);
      renderSimViewport();
      applySimLiquidGlass();
    });
  });
  document.querySelectorAll("[data-sim-lang-btn]").forEach(function (btn) {
    btn.addEventListener("click", function () {
      simState.lang = btn.getAttribute("data-sim-lang-btn");
      setActiveInGroup("data-sim-lang-btn", simState.lang);
      applySimDrawerTranslations();
      renderSimViewport();
    });
  });

  // Settings Drawer: Display, Crop 4-Edge, Liquid Glass
  if (simAutoRotateBtn) {
    simAutoRotateBtn.addEventListener("click", function () {
      simState.autoRotate = !simState.autoRotate;
      simAutoRotateBtn.textContent = simState.autoRotate ? "ON" : "OFF";
      simAutoRotateBtn.classList.toggle("is-active", simState.autoRotate);
      renderSimViewport();
    });
  }
  document.querySelectorAll("[data-sim-aspect]").forEach(function (btn) {
    btn.addEventListener("click", function () {
      simState.aspect = btn.getAttribute("data-sim-aspect");
      setActiveInGroup("data-sim-aspect", simState.aspect);
      if (simState.aspect === "ipad") {
        simState.device = "ipad";
        simState.landscape = false;
        setActiveInGroup("data-sim-device", "ipad");
      } else if (simState.aspect === "iphone" && simState.device === "ipad") {
        simState.device = "iphone17";
        setActiveInGroup("data-sim-device", "iphone17");
      }
      renderSimViewport();
    });
  });

  function bindCropSlider(el, prop) {
    if (!el) return;
    el.addEventListener("input", function () {
      simState[prop] = parseInt(el.value, 10) || 0;
      renderSimViewport();
    });
  }
  bindCropSlider(simCropTopEl, "cropTop");
  bindCropSlider(simCropBottomEl, "cropBottom");
  bindCropSlider(simCropLeftEl, "cropLeft");
  bindCropSlider(simCropRightEl, "cropRight");

  if (simSaveCropBtn) {
    simSaveCropBtn.addEventListener("click", function () {
      showSimToast((simState.lang === "en" ? "4-Edge Crop Saved: " : "Crop 4 Sisi Tersimpan: ") +
        simState.cropTop + "/" + simState.cropBottom + "/" + simState.cropLeft + "/" + simState.cropRight + " px");
    });
  }
  if (simLiquidGlassBtn) {
    simLiquidGlassBtn.addEventListener("click", function () {
      simState.liquidGlass = !simState.liquidGlass;
      applySimLiquidGlass();
      showSimToast(simState.lang === "en"
        ? (simState.liquidGlass ? "Liquid Glass Blur Enabled" : "Liquid Glass Blur Disabled")
        : (simState.liquidGlass ? "Liquid Glass Aktif" : "Liquid Glass Dinonaktifkan"));
    });
  }
  if (simGlassSlider) {
    simGlassSlider.addEventListener("input", function () {
      simState.glassBlur = parseInt(simGlassSlider.value, 10) || 0;
      simState.liquidGlass = simState.glassBlur > 0;
      applySimLiquidGlass();
    });
  }

  // Settings Drawer: Direct Audio without Bluetooth
  document.querySelectorAll("[data-sim-audio]").forEach(function (btn) {
    btn.addEventListener("click", function () {
      simState.audioTarget = btn.getAttribute("data-sim-audio");
      setActiveInGroup("data-sim-audio", simState.audioTarget);
      syncAudioControls();
      renderSimViewport();
    });
  });
  if (simVolSlider) {
    simVolSlider.addEventListener("input", function () {
      simState.volume = parseInt(simVolSlider.value, 10) || 0;
      syncAudioControls();
    });
  }
  if (simBufSlider) {
    simBufSlider.addEventListener("input", function () {
      simState.bufferIdx = parseInt(simBufSlider.value, 10) || 0;
      syncAudioControls();
    });
  }
  if (simLipSyncSlider) {
    simLipSyncSlider.addEventListener("input", function () {
      simState.lipsyncIdx = parseInt(simLipSyncSlider.value, 10) || 0;
      syncAudioControls();
    });
  }
  if (simBtFallbackBtn) {
    simBtFallbackBtn.addEventListener("click", function () {
      simState.btFallback = !simState.btFallback;
      syncAudioControls();
      showSimToast(simState.lang === "en"
        ? (simState.btFallback ? "Manual Bluetooth fallback enabled" : "Returned to Direct Audio (No Bluetooth)")
        : (simState.btFallback ? "Jalur cadangan Bluetooth diaktifkan" : "Kembali ke Audio Langsung Tanpa Bluetooth"));
    });
  }

  // Settings Drawer: Trackpad
  if (simTrackpadSlider) {
    simTrackpadSlider.addEventListener("input", function () {
      simState.trackpadSpeed = parseInt(simTrackpadSlider.value, 10) || 100;
      updateTrackpadReadout();
    });
  }
  if (simSaveTrackpadBtn) {
    simSaveTrackpadBtn.addEventListener("click", function () {
      showSimToast((simState.lang === "en" ? "Trackpad speed saved: " : "Kecepatan trackpad disimpan: ") + simState.trackpadSpeed + "%");
    });
  }

  // Settings Drawer: Clean Universal Clipboard + 13 Chips
  if (simClipboardToggleBtn) {
    simClipboardToggleBtn.addEventListener("click", function () {
      simState.clipboardSync = !simState.clipboardSync;
      syncClipboardStatus();
    });
  }
  if (simKbBtn) {
    simKbBtn.addEventListener("click", function () {
      simState.keyboardOpen = !simState.keyboardOpen;
      simKbBtn.classList.toggle("is-active", simState.keyboardOpen);
      renderSimViewport();
    });
  }

  document.querySelectorAll(".sim-chip-btn[data-sim-chip]").forEach(function (chip) {
    chip.addEventListener("click", function () {
      var act = chip.getAttribute("data-sim-chip");
      var isEn = simState.lang === "en";
      simState.stopped = false;
      if (act === "home") {
        simState.landscape = false;
        simState.screen = "home";
        renderSimViewport();
        showSimToast("Home (Ctrl+1)");
      } else if (act === "recent") {
        simState.landscape = false;
        simState.screen = "recents";
        renderSimViewport();
        showSimToast("Recent Apps (Ctrl+2)");
      } else if (act === "selectall") {
        showSimToast(isEn ? "Selected all items on iPhone (Ctrl+A)" : "Pilih semua item aktif (Ctrl+A)");
      } else if (act === "copy") {
        triggerCopyLinkDemo();
      } else if (act === "paste") {
        triggerCopyPcDemo();
      } else if (act === "cut") {
        showSimToast(isEn ? "Cut selection on iPhone (Ctrl+X)" : "Potong teks iPhone (Ctrl+X)");
      } else if (act === "undo") {
        showSimToast(isEn ? "Undid last edit on iPhone (Ctrl+Z)" : "Urungkan aksi iPhone (Ctrl+Z)");
      } else if (act === "unlock") {
        simState.stealth = false;
        simState.screen = "home";
        renderSimViewport();
        showSimToast(isEn ? "Woke & unlocked iPhone (Alt+U)" : "Bangunkan & Buka Kunci (Alt+U)");
      } else if (act === "lock") {
        simState.stealth = false;
        simState.screen = "lockscreen";
        renderSimViewport();
        showSimToast(isEn ? "iPhone Locked (Alt+L)" : "Layar iPhone Dikunci (Alt+L)");
      } else if (act === "mute" && simBtnMute) {
        simBtnMute.click();
      } else if (act === "kb" && simKbBtn) {
        simKbBtn.click();
      } else if (act === "rotate" && simBtnRotate) {
        simBtnRotate.click();
      } else if (act === "stealth") {
        simState.stealth = !simState.stealth;
        renderSimViewport();
        showSimToast(isEn
          ? (simState.stealth ? "Physical Screen Dimmed 0% (Alt+D)" : "Physical Brightness Restored (Alt+D)")
          : (simState.stealth ? "Layar Fisik iPhone Redup 0% (Alt+D)" : "Kecerahan Layar Fisik Pulih (Alt+D)"));
      }
    });
  });

  // Settings Drawer: Updates & Privacy Wipe
  if (simCheckUpdBtn) {
    simCheckUpdBtn.addEventListener("click", function () {
      var msg = simState.lang === "en"
        ? "iPhone Link v5.1.0 is up to date!"
        : "iPhone Link v5.1.0 adalah versi terbaru!";
      if (simUpdStatusEl) simUpdStatusEl.textContent = "v5.1.0";
      showSimToast(msg);
    });
  }
  if (simWipeBtn) {
    simWipeBtn.addEventListener("click", function () {
      showSimToast(simState.lang === "en"
        ? "Local PIN & session privacy data cleared!"
        : "PIN & data privasi lokal bersih terhapus!");
    });
  }

  // Mode B Drawer: LocalSend Built-In Two-Way File Transfer Simulation
  function runLocalSendTransfer(fileName, fileSize, direction, speedTxt) {
    if (simState.lsBusy) return;
    simState.lsBusy = true;
    if (simLsIncomingBoxEl) simLsIncomingBoxEl.hidden = true;
    if (simLsProgWrapEl) simLsProgWrapEl.hidden = false;
    if (simLsProgLabelEl) simLsProgLabelEl.textContent = fileName + " (" + fileSize + ")";

    var isEn = simState.lang === "en";
    var steps = [
      { pct: 28, meta: speedTxt + " · " + (isEn ? "ETA 2s" : "Sisa ~2 dtk"), delay: 90 },
      { pct: 67, meta: speedTxt + " · " + (isEn ? "ETA 1s" : "Sisa ~1 dtk"), delay: 220 },
      { pct: 100, meta: speedTxt + " · " + (isEn ? "Complete" : "Selesai"), delay: 360 }
    ];

    clearTimeout(simState.lsTimer);
    if (simLsProgPctEl) simLsProgPctEl.textContent = "0%";
    if (simLsProgFillEl) simLsProgFillEl.style.width = "0%";

    steps.forEach(function (st, idx) {
      setTimeout(function () {
        if (simLsProgPctEl) simLsProgPctEl.textContent = st.pct + "%";
        if (simLsProgFillEl) simLsProgFillEl.style.width = st.pct + "%";
        if (simLsProgMetaEl) simLsProgMetaEl.textContent = st.meta;
        if (idx === steps.length - 1) {
          simState.lsBusy = false;
          simState.lsHistory.unshift({
            name: fileName,
            size: fileSize,
            dir: direction,
            time: "Baru saja",
            timeEn: "Just now"
          });
          if (simState.lsHistory.length > 5) {
            simState.lsHistory.length = 5;
          }
          renderLocalSendHistory();
          showSimToast(direction === "recv"
            ? (isEn ? "Saved to Downloads/iPhoneLink: " + fileName : "Tersimpan ke Downloads/iPhoneLink: " + fileName)
            : (isEn ? "Sent to iPhone via LocalSend: " + fileName : "Terkirim ke iPhone via LocalSend: " + fileName));
        }
      }, st.delay);
    });
  }

  if (simLsRescanBtn) {
    simLsRescanBtn.addEventListener("click", function () {
      var isEn = simState.lang === "en";
      if (simLsPeerStatusEl) {
        simLsPeerStatusEl.textContent = isEn ? "Scanning local Wi-Fi..." : "Memindai Wi-Fi lokal...";
      }
      setTimeout(function () {
        if (simLsPeerStatusEl) {
          simLsPeerStatusEl.textContent = isEn
            ? "iPhone 17 Pro · Ready to Receive"
            : "iPhone 17 Pro · Siap Menerima";
        }
        showSimToast(isEn ? "Found iPhone 17 Pro on Wi-Fi" : "iPhone 17 Pro siap di jaringan Wi-Fi");
      }, 320);
    });
  }

  if (simLsDropzoneEl) {
    simLsDropzoneEl.addEventListener("dragover", function (e) {
      e.preventDefault();
      simLsDropzoneEl.classList.add("is-dragover");
    });
    simLsDropzoneEl.addEventListener("dragleave", function () {
      simLsDropzoneEl.classList.remove("is-dragover");
    });
    simLsDropzoneEl.addEventListener("drop", function (e) {
      e.preventDefault();
      simLsDropzoneEl.classList.remove("is-dragover");
      runLocalSendTransfer("Liburan_Bali_4K.mov", "48.2 MB", "sent", "~32.4 MB/s");
    });
    simLsDropzoneEl.addEventListener("click", function () {
      runLocalSendTransfer("Liburan_Bali_4K.mov", "48.2 MB", "sent", "~32.4 MB/s");
    });
  }

  if (simLsSendBtn) {
    simLsSendBtn.addEventListener("click", function () {
      runLocalSendTransfer("Liburan_Bali_4K.mov", "48.2 MB", "sent", "~32.4 MB/s");
    });
  }

  if (simLsRecvBtn) {
    simLsRecvBtn.addEventListener("click", function () {
      var isEn = simState.lang === "en";
      if (simState.lsQuickSave) {
        runLocalSendTransfer("Foto_Keluarga_HD.jpg", "6.8 MB", "recv", "~28.6 MB/s");
      } else if (simLsIncomingBoxEl && simLsIncomingFileEl) {
        simLsIncomingFileEl.textContent = isEn
          ? "iPhone 17 Pro wants to send Family_Photo_HD.jpg (6.8 MB)"
          : "iPhone 17 Pro ingin mengirim Foto_Keluarga_HD.jpg (6.8 MB)";
        simLsIncomingBoxEl.hidden = false;
      }
    });
  }

  if (simLsAcceptBtn) {
    simLsAcceptBtn.addEventListener("click", function () {
      runLocalSendTransfer("Foto_Keluarga_HD.jpg", "6.8 MB", "recv", "~28.6 MB/s");
    });
  }

  if (simLsDeclineBtn) {
    simLsDeclineBtn.addEventListener("click", function () {
      if (simLsIncomingBoxEl) simLsIncomingBoxEl.hidden = true;
      showSimToast(simState.lang === "en" ? "Incoming file declined" : "Penerimaan file ditolak");
    });
  }

  if (simLsQuickSaveBtn) {
    simLsQuickSaveBtn.addEventListener("click", function () {
      simState.lsQuickSave = !simState.lsQuickSave;
      simLsQuickSaveBtn.textContent = simState.lsQuickSave ? "ON" : "OFF";
      simLsQuickSaveBtn.classList.toggle("is-active", simState.lsQuickSave);
    });
  }

  if (simLsPinToggleBtn) {
    simLsPinToggleBtn.addEventListener("click", function () {
      simState.lsPinOn = !simState.lsPinOn;
      simLsPinToggleBtn.textContent = simState.lsPinOn ? "ON" : "OFF";
      simLsPinToggleBtn.classList.toggle("is-active", simState.lsPinOn);
      if (simLsPinBoxEl) simLsPinBoxEl.hidden = !simState.lsPinOn;
    });
  }

  /* --------------------------------------------------------------------------
     6. FULL SITE LANGUAGE SWITCHER (ID <-> EN) & CHECKSUM VERIFIER (v5.1.0)
     -------------------------------------------------------------------------- */
  var langIdBtn = document.getElementById("btn-lang-id");
  var langEnBtn = document.getElementById("btn-lang-en");

  var SHA_TABLE = {
    setup: {
      name: "iPhone-Link-v5.1.0-Setup.exe",
      size: "52.75 MiB",
      sha: "C0E6670208B85D0079377302CF578EAA8ECBB16917B9300DB7C6F2A2359E6F8E"
    },
    zip: {
      name: "iPhone-Link-Win64-Native-Rust-v5.1.0.zip",
      size: "10.98 MiB",
      sha: "44CD9F7AC8AB0E6C1B1D6960A8CE87E20EB51F38FA60A499775F7EC03B42A958"
    },
    exe: {
      name: "iPhone Link.exe",
      size: "27.08 MiB",
      sha: "FF71CC7362DA9438DBB6CA13031E107F44EE841F48EC9D6063B9F7E0AE7CF388"
    }
  };
  var activeShaKey = "setup";
  var shaLbl = document.getElementById("sha-label");
  var shaVal = document.getElementById("sha-value");
  var copyShaBtn = document.getElementById("btn-copy-sha");

  function renderChecksumReadout() {
    var entry = SHA_TABLE[activeShaKey] || SHA_TABLE.setup;
    if (shaLbl) shaLbl.textContent = "SHA-256 (" + entry.name + " - " + entry.size + "):";
    if (shaVal) shaVal.textContent = entry.sha;
  }

  function applySiteLanguage(lang) {
    siteLang = lang === "en" ? "en" : "id";
    rootHtml.setAttribute("lang", siteLang);
    rootHtml.setAttribute("data-lang", siteLang);

    if (langIdBtn) langIdBtn.classList.toggle("is-active", siteLang === "id");
    if (langEnBtn) langEnBtn.classList.toggle("is-active", siteLang === "en");

    document.querySelectorAll("[data-id][data-en]").forEach(function (el) {
      el.textContent = el.getAttribute("data-" + siteLang);
    });

    var fbDev = document.getElementById("fb-device");
    var fbMsg = document.getElementById("fb-msg");
    if (fbDev) fbDev.placeholder = "iPhone 17 Pro / iPhone 11 Pro Max / iPad (iOS 17-27, Win 10/11)";
    if (fbMsg) fbMsg.placeholder = siteLang === "en" ? "Share your experience, feature ideas, or feedback..." : "Ceritakan pengalaman, ide fitur, atau hal yang ingin ditingkatkan...";

    updateHeroStack(activeHeroDev);
    simState.lang = siteLang;
    setActiveInGroup("data-sim-lang-btn", siteLang);
    applySimDrawerTranslations();
    renderSimViewport();
    renderChecksumReadout();
    syncNavPillToActive();
    requestAnimationFrame(syncNavPillToActive);
    renderLiveGitHubStats(siteLang, false, false);

    try {
      localStorage.setItem("il_site_lang", siteLang);
    } catch (e) {}
  }

  if (langIdBtn) langIdBtn.addEventListener("click", function () { applySiteLanguage("id"); });
  if (langEnBtn) langEnBtn.addEventListener("click", function () { applySiteLanguage("en"); });

  /* --------------------------------------------------------------------------
     7. SHORTCUTS FILTER TABS, CHECKSUM SELECTOR, FEEDBACK FORM & FAQ
     -------------------------------------------------------------------------- */
  document.querySelectorAll("[data-sc-filter]").forEach(function (tab) {
    tab.addEventListener("click", function () {
      var cat = tab.getAttribute("data-sc-filter");
      setActiveInGroup("data-sc-filter", cat);
      document.querySelectorAll(".shortcut-row").forEach(function (row) {
        row.hidden = (cat !== "all" && row.getAttribute("data-sc-cat") !== cat);
      });
    });
  });

  document.querySelectorAll("[data-sha-pick]").forEach(function (btn) {
    btn.addEventListener("click", function () {
      var k = btn.getAttribute("data-sha-pick");
      if (!SHA_TABLE[k]) return;
      activeShaKey = k;
      setActiveInGroup("data-sha-pick", k);
      renderChecksumReadout();
    });
  });

  if (copyShaBtn && shaVal) {
    copyShaBtn.addEventListener("click", function () {
      var txt = shaVal.textContent;
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(txt).catch(function () {});
      }
      copyShaBtn.textContent = siteLang === "en" ? "Copied!" : "Tersalin!";
      setTimeout(function () {
        copyShaBtn.textContent = siteLang === "en" ? "Copy SHA-256" : "Salin SHA-256";
      }, 1500);
    });
  }

  var fbForm = document.getElementById("feedback-form");
  if (fbForm) {
    fbForm.addEventListener("submit", function (e) {
      e.preventDefault();
      var typ = (document.getElementById("fb-type") || {}).value || "Feedback";
      var dev = (document.getElementById("fb-device") || {}).value || "Windows 11 / iOS 17-27";
      var msg = (document.getElementById("fb-msg") || {}).value || "";
      var title = encodeURIComponent("[v5.1.0 " + typ + "] " + dev);
      var body = encodeURIComponent("**Category:** " + typ + "\n**Device / OS:** " + dev + "\n\n**Message:**\n" + msg);
      window.open("https://github.com/kelvindaniyar/iphone-link/issues/new?title=" + title + "&body=" + body, "_blank", "noopener");
    });
  }

  document.querySelectorAll(".faq-q").forEach(function (qBtn) {
    qBtn.addEventListener("click", function () {
      var item = qBtn.closest(".faq-item");
      if (!item) return;
      var willOpen = !item.classList.contains("open");
      item.classList.toggle("open", willOpen);
      qBtn.setAttribute("aria-expanded", willOpen ? "true" : "false");
      var ico = qBtn.querySelector(".faq-ico");
      if (ico) ico.textContent = willOpen ? "-" : "+";
    });
  });

  /* --------------------------------------------------------------------------
     8. INITIAL RENDER
     -------------------------------------------------------------------------- */
  var savedLang = "id";
  try {
    var l = localStorage.getItem("il_site_lang");
    if (l === "id" || l === "en") savedLang = l;
  } catch (e) {}
  setSimDrawerMode("settings");
  applySiteLanguage(savedLang);
})();
