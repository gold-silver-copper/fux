# .picker.awk: one frame of .picker (unified workspaces + tabs tree).
# ROWS has tab-separated lines of 13 fields:
#   1 key (WS or WS/TAB), 2 kind (w or t), 3 order (rank or tab number), 4 pr (0 notice, 1 idle,
#   2 runs, 3 ended), 5 mark (1 unseen notice), 6 now (1 current ws/tab), 7 name, 8 title/summary,
#   9 where (tab names or cwd), 10 state, 11 ws, 12 extra (ws tabs summary), 13 recent (ws newest tab).
# Paths are never taken from ROWS: built from IN (session dir) / ws [/ name].
# Environment: IN, SEL, DEF, OP, OPEN (space-padded expanded workspace names), FILTERING, F, COLS,
# LINES, WSNAME, POS, NWL, NWA, KEYS, PROMPT, MSG, STATE.
# Writes 8 lines to STATE: key, dir, count, title, now, wants, kind, ws.
# Run with LC_ALL=C: text is measured and cut by its UTF-8 characters, portable across gawk/mawk/nawk/busybox.
function clean(s) { gsub(/[\001-\037\177]/, " ", s); return s }
function same(a, b) { return ("" a) == ("" b) }
function valid(s) { return s ~ /^[A-Za-z0-9_][A-Za-z0-9._-]*$/ && length(s) <= 64 }
function wide(s, i,   b0, b1, b2, cp) {
  b0 = ORD[substr(s, i, 1)]
  if (b0 < 224) return 1
  b1 = ORD[substr(s, i + 1, 1)] % 64; b2 = ORD[substr(s, i + 2, 1)] % 64
  if (b0 < 240) {
    cp = (b0 % 16) * 4096 + b1 * 64 + b2
    return ((cp >= 4352 && cp <= 4447) || (cp >= 11904 && cp <= 42191 && cp != 12351) || (cp >= 44032 && cp <= 55203) \
      || (cp >= 63744 && cp <= 64255) || (cp >= 65040 && cp <= 65049) || (cp >= 65072 && cp <= 65135) \
      || (cp >= 65280 && cp <= 65376) || (cp >= 65504 && cp <= 65510)) ? 2 : 1
  }
  cp = (b0 % 8) * 262144 + b1 * 64 + b2 * 64 + ORD[substr(s, i + 3, 1)] % 64
  return ((cp >= 127744 && cp <= 129791) || (cp >= 131072 && cp <= 262141)) ? 2 : 1
}
function ulen(s,   i, l, c, b) {
  l = length(s); if (s ~ /^[ -~]*$/) return l
  c = 0
  for (i = 1; i <= l; i++) { b = ORD[substr(s, i, 1)]; if (b < 128) c++; else if (b >= 192) c += wide(s, i) }
  return c
}
function ucut(s, w,   i, l, c, b, cw) {
  l = length(s); if (l <= w) return s
  if (s ~ /^[ -~]*$/) return substr(s, 1, w)
  c = 0
  for (i = 1; i <= l; i++) {
    b = ORD[substr(s, i, 1)]
    if (b >= 128 && b < 192) continue
    cw = b < 128 ? 1 : wide(s, i)
    if (c + cw > w) return substr(s, 1, i - 1)
    c += cw
  }
  return s
}
function fit(s, w,   l) {
  if (w <= 0) return ""
  l = ulen(s)
  if (l > w) { s = ucut(s, w - 1) "…"; l = ulen(s) }
  return s substr(SP, 1, w - l)
}
function cut(s, w) { s = ucut(s, w); return s substr(SP, 1, w - ulen(s)) }
function rep(s, w,   t) { t = ""; while (w-- > 0) t = t s; return t }
function subseq(h, f,   i, j, lh, lf) {
  lh = length(h); lf = length(f); j = 1
  for (i = 1; i <= lh && j <= lf; i++) if (substr(h, i, 1) == substr(f, j, 1)) j++
  return j > lf
}
function score(name, rest,   at) {
  if (F == "") return 0
  at = index(name, F)
  if (at == 1) return 0
  if (at) return 1
  if (index(rest, F)) return 2
  if (subseq(name, F)) return 3
  if (subseq(name " " rest, F)) return 4
  return -1
}
function load(dir, k,   p, line, m, last, i, first, nv) {
  split("", SC); split("", PV); m = 0; p = dir "/shown/screen"
  if ((getline line < p) <= 0) { close(p); p = dir "/main/screen"; if ((getline line < p) <= 0) { close(p); return 0 } }
  SC[++m] = line
  while ((getline line < p) > 0) SC[++m] = line
  close(p)
  last = m; while (last > 0 && SC[last] ~ /^[ \t]*$/) last--
  first = last - k + 1; if (first < 1) first = 1
  nv = 0
  for (i = first; i <= last; i++) { line = clean(SC[i]); sub(/ +$/, "", line); PV[++nv] = line }
  return nv
}
function ttl(r,   t) {
  t = clean(R[r, 8])
  if (R[r, 2] == "t" && R[r, 10] != "runs" && R[r, 10] != "") t = (t == "" ? "" : t " · ") R[r, 10]
  return t
}
function is_open(ws) { return index(OPEN, " " ws " ") > 0 }
function strip(m, it,   i, k, p, s, l, used, nl) {
  nl = 1; FT[1] = ""; used = 0
  for (i = 1; i <= m; i++) {
    split(it[i], p, GS); k = p[1]; s = p[2]
    l = ulen(k) + 1 + ulen(s) + (used ? 3 : 1)
    if (used && used + l > W) { nl++; FT[nl] = ""; used = 0; l = ulen(k) + 1 + ulen(s) + 1 }
    FT[nl] = FT[nl] (used ? GREY " · " Z : " ") BOLD k Z " " s
    used += l
  }
  return nl
}
BEGIN {
  for (i = 1; i < 256; i++) ORD[sprintf("%c", i)] = i
  SP = sprintf("%400s", "")
  E = "\033["; Z = E "m"; BOLD = E "1m"; DIM = E "2m"; REV = E "7m"; GREY = E "90m"; YEL = E "33m"; GRN = E "32m"; CYAN = E "36m"
  GS = "\035"; RSEP = "\034"
  W = ENVIRON["COLS"] + 0; H = ENVIRON["LINES"] + 0
  RW = W; RH = H
  if (W < 24) W = 24; if (W > 400) W = 400; if (H < 8) H = 8
  typed = ENVIRON["F"]; F = tolower(typed); want = ENVIRON["SEL"]; op = ENVIRON["OP"]
  filtering = ENVIRON["FILTERING"] == 1; OPEN = ENVIRON["OPEN"]; WSNAME = ENVIRON["WSNAME"]
  rows = ENVIRON["ROWS"]; nr = 0; nw = 0; hid = 0; taken_tab = 0; taken_ws = 0
  while ((getline line < rows) > 0) {
    if (split(line, x, "\t") != 13) continue
    if (!valid(x[11]) || !valid(x[7])) continue
    if (x[2] != "w" && x[2] != "t") continue
    nr++
    for (i = 1; i <= 13; i++) R[nr, i] = x[i]
    R[nr, 14] = x[2] == "w" ? ENVIRON["IN"] "/" x[11] : ENVIRON["IN"] "/" x[11] "/" x[7]
    R[nr, 15] = (x[2] == "w" && valid(x[13])) ? R[nr, 14] "/" x[13] : ""
    if (x[2] == "w") {
      nw++; WROW[nw] = nr; WTC[nw] = 0
      if (same(x[7], typed)) taken_ws = 1
    } else if (nw > 0 && same(x[11], R[WROW[nw], 11])) {
      WTC[nw]++; WTAB[nw, WTC[nw]] = nr
      if (same(x[11], WSNAME) && same(x[7], typed)) taken_tab = 1
    }
  }
  close(rows)

  # Build visible ordered list O[1..n] with per-row match scores SC_O[1..n].
  n = 0
  if (F == "") {
    for (wi = 1; wi <= nw; wi++) {
      wr = WROW[wi]
      if (R[wr, 4] == 3 && R[wr, 6] != 1) { hid++; continue }
      O[++n] = wr; SC_O[n] = 0
      if (is_open(R[wr, 11])) {
        for (ti = 1; ti <= WTC[wi]; ti++) { O[++n] = WTAB[wi, ti]; SC_O[n] = 0 }
      }
    }
  } else {
    mg = 0
    for (wi = 1; wi <= nw; wi++) {
      wr = WROW[wi]
      ws_s = score(tolower(R[wr, 7]), tolower(R[wr, 8] " " R[wr, 9]))
      best = ws_s >= 0 ? ws_s : 999
      mt = 0
      for (ti = 1; ti <= WTC[wi]; ti++) {
        tr = WTAB[wi, ti]
        ts = score(tolower(R[tr, 7]), tolower(R[tr, 8] " " R[tr, 9] " " R[tr, 11]))
        if (ts >= 0) {
          mt++; MT[wi, mt] = tr; MTS[wi, mt] = ts
          if (ts < best) best = ts
        }
      }
      if (ws_s < 0 && mt == 0) continue
      if (ws_s >= 0 && mt == 0) {
        for (ti = 1; ti <= WTC[wi]; ti++) { mt++; MT[wi, mt] = WTAB[wi, ti]; MTS[wi, mt] = ws_s + 5 }
      }
      MTC[wi] = mt; G_S[wi] = best; G_W[++mg] = wi; WS_S[wi] = ws_s
    }
    for (i = 2; i <= mg; i++) {
      v = G_W[i]; j = i - 1
      while (j >= 1 && G_S[G_W[j]] > G_S[v]) { G_W[j + 1] = G_W[j]; j-- }
      G_W[j + 1] = v
    }
    for (gi = 1; gi <= mg; gi++) {
      wi = G_W[gi]; wr = WROW[wi]
      O[++n] = wr; SC_O[n] = WS_S[wi] >= 0 ? WS_S[wi] : 50
      mt = MTC[wi]
      for (i = 2; i <= mt; i++) {
        v = MT[wi, i]; vs = MTS[wi, i]; j = i - 1
        while (j >= 1 && MTS[wi, j] > vs) { MT[wi, j + 1] = MT[wi, j]; MTS[wi, j + 1] = MTS[wi, j]; j-- }
        MT[wi, j + 1] = v; MTS[wi, j + 1] = vs
      }
      for (i = 1; i <= mt; i++) { O[++n] = MT[wi, i]; SC_O[n] = MTS[wi, i] }
    }
    if (valid(typed)) {
      if (!taken_tab) {
        nr++; R[nr, 1] = typed; R[nr, 2] = "newtab"; R[nr, 7] = typed; R[nr, 11] = WSNAME
        O[++n] = nr; SC_O[n] = 98
      }
      if (!taken_ws) {
        nr++; R[nr, 1] = typed; R[nr, 2] = "newws"; R[nr, 7] = typed; R[nr, 11] = typed
        O[++n] = nr; SC_O[n] = 99
      }
    }
  }

  # Selection: keep SEL if present; else DEF (focused tab) when unfiltered; when filtering, pick
  # best-scoring row (preferring a direct tab match over a workspace header on equal score).
  sel = 0
  for (i = 1; i <= n; i++) if (want != "" && same(R[O[i], 1], want)) { sel = i; break }
  if (!sel && want == "" && F == "" && ENVIRON["DEF"] != "") {
    for (i = 1; i <= n; i++) if (same(R[O[i], 1], ENVIRON["DEF"])) { sel = i; break }
  }
  if (!sel && n > 0) {
    if (F != "") {
      best = 999; sel = 1
      for (i = 1; i <= n; i++) {
        k = R[O[i], 2]; sc = SC_O[i]
        eff = sc * 2 + (k == "w" ? 1 : 0)
        if (eff < best) { best = eff; sel = i }
      }
    } else {
      sel = 1
      for (i = 1; i <= n; i++) if (R[O[i], 2] == "t") { sel = i; break }
    }
  }

  # Footer: C-b.d/ keys plus the tree's own keys.
  m = 0
  nk = split(ENVIRON["KEYS"], ks, RSEP); dg = ""
  for (i = 1; i <= nk; i++) {
    if (ks[i] == "") continue
    split(ks[i], p, GS)
    if (p[1] ~ /^[0-9]$/) {
      if (dg == "") { dg = p[1]; dc = p[2]; sub(/[0-9]+$/, "N", dc); it[++m] = ""; dm = m }
      last = p[1]; it[dm] = dg (last != dg ? "-" last : "") GS dc; continue
    }
    it[++m] = ks[i]
  }
  split("W" GS "new workspace|↑↓" GS "move|←→" GS "fold|enter" GS "go|," GS "rename|space" GS "next ●|C-d" GS "clean ended" (hid ? " (" hid ")" : "") "|esc" GS "leave", it2, "|")
  for (i = 1; i in it2; i++) it[++m] = it2[i]
  nf = strip(m, it); if (nf > 4) nf = 4
  BH = H - 3 - nf

  if (op == "up") sel--; else if (op == "down") sel++
  else if (op == "pgup") sel -= BH; else if (op == "pgdn") sel += BH
  else if (op == "home") sel = 1; else if (op == "end") sel = n
  else if (op == "right" && sel >= 1 && sel < n && R[O[sel], 2] == "w" && R[O[sel + 1], 2] == "t" && same(R[O[sel + 1], 11], R[O[sel], 11])) sel++
  if (sel > n) sel = n; if (sel < 1) sel = 1

  # Next tab wanting attention (unseen notice first, then idle): across all live workspaces
  # when unfiltered (including folded ones), or matching rows when filtering.
  nx = ""
  if (n > 0) {
    for (pass = 0; pass <= 1 && nx == ""; pass++) {
      if (F == "") {
        base = O[sel]
        for (i = 1; i <= nr && nx == ""; i++) {
          r = (base - 1 + i) % nr + 1
          if (R[r, 2] == "t" && R[r, 4] == pass && R[r, 6] != 1) nx = R[r, 1]
        }
      } else {
        for (i = 1; i <= n && nx == ""; i++) {
          r = O[(sel - 1 + i) % n + 1]
          if (R[r, 2] == "t" && R[r, 4] == pass && R[r, 6] != 1) nx = R[r, 1]
        }
      }
    }
  }
  st = ENVIRON["STATE"]
  if (n) {
    r = O[sel]
    print R[r, 1] > st; print R[r, 14] > st; print n > st; print clean(R[r, 8]) > st
    print R[r, 6] > st; print nx > st; print R[r, 2] > st; print R[r, 11] > st
  } else {
    print "" > st; print "" > st; print 0 > st; print "" > st
    print 0 > st; print "" > st; print "" > st; print WSNAME > st
  }
  close(st)

  # Header: current workspace & tab position, live/total workspaces, filter.
  ws_info = ""
  if (ENVIRON["NWA"] != "") ws_info = "   " ENVIRON["NWL"] (ENVIRON["NWL"] != ENVIRON["NWA"] ? "/" ENVIRON["NWA"] : "") " workspaces"
  hp = " " clean(WSNAME) (ENVIRON["POS"] != "" ? " · " ENVIRON["POS"] : "") ws_info
  hs = BOLD " " clean(WSNAME) (ENVIRON["POS"] != "" ? " · " ENVIRON["POS"] : "") Z (ws_info != "" ? GREY ws_info Z : "")
  right = filtering ? "filter: " clean(typed) "▏" : "/ filter" (hid ? " (+" hid " ended)" : "")
  gap = W - ulen(hp) - ulen(right) - 1
  if (gap >= 1) LN[1] = hs substr(SP, 1, gap) (filtering ? BOLD : GREY) right Z
  else LN[1] = cut(hp, W)

  LW = W; PW = 0
  if (W >= 72) { LW = int(W * 0.45); if (LW < 36) LW = 36; PW = W - LW - 1 }
  top = int((sel - 1) / BH) * BH
  nw_col = 4; tw_col = 0
  for (i = 1; i <= n; i++) {
    r = O[i]; if (R[r, 2] != "t") continue
    l = ulen(clean(R[r, 7])); if (l > nw_col) nw_col = l
    l = ulen(ttl(r)); if (l > tw_col) tw_col = l
  }
  if (nw_col > 18) nw_col = 18; if (nw_col > int(LW / 3)) nw_col = int(LW / 3)
  room = LW - 8 - nw_col - 2
  if (tw_col > int(room * 0.6)) tw_col = int(room * 0.6)
  ww_col = room - tw_col - 2; if (ww_col < 0) ww_col = 0

  for (y = 1; y <= BH; y++) {
    i = top + y
    if (i <= n) {
      r = O[i]; k = R[r, 2]
      if (k == "newtab" || k == "newws") {
        L = fit("  + new " (k == "newws" ? "workspace " : "tab ") clean(R[r, 7]), LW)
        L = (i == sel ? REV "▌" substr(L, 2) : GRN L) Z; BL[y] = L; continue
      }
      m1 = R[r, 5] == 1 ? "●" : " "; m2 = R[r, 6] == 1 ? "*" : " "
      if (k == "w") {
        ic = R[r, 8] == "empty" ? "·" : (F != "" || is_open(R[r, 11])) ? "▼" : "▶"
        wsum = clean(R[r, 8])
        wrem = LW - 6
        wname_s = clean(R[r, 7])
        if (ulen(wname_s) + 2 + ulen(wsum) > wrem) {
          wname_s = fit(wname_s, wrem - ulen(wsum) - 2)
        }
        wpad = wrem - ulen(wname_s) - ulen(wsum)
        if (wpad < 0) wpad = 0
        if (i == sel) L = REV "▌" ic " " m1 m2 " " wname_s substr(SP, 1, wpad) wsum Z
        else {
          d = R[r, 4] == 3 ? DIM : ""
          L = " " GREY ic Z " " YEL m1 Z CYAN m2 Z " " d BOLD wname_s Z substr(SP, 1, wpad) GREY wsum Z
        }
      } else {
        num = sprintf("%2s ", R[r, 3])
        nm = fit(clean(R[r, 7]), nw_col); tt = fit(ttl(r), tw_col); wh = fit(clean(R[r, 9]), ww_col)
        if (i == sel) L = REV "▌ " num m1 m2 " " nm "  " tt "  " wh Z
        else {
          d = R[r, 4] == 3 ? DIM : ""
          L = "  " GREY num Z YEL m1 Z CYAN m2 Z " " d BOLD nm Z d "  " (R[r, 4] == 1 ? GRN : "") tt Z d "  " GREY wh Z
        }
      }
    } else if (y == 1 && n == 0) L = fit("  " (F != "" ? "nothing matches" : "no tabs here"), LW)
    else L = substr(SP, 1, LW)
    BL[y] = L
  }

  split("", PL)
  if (PW > 0 && n > 0) {
    r = O[sel]; k = R[r, 2]
    if (k == "newtab" || k == "newws") {
      PL[1] = BOLD fit("enter starts " (k == "newws" ? "a workspace" : "a tab") " called " clean(R[r, 7]), PW) Z
      PL[2] = fit(k == "newws" ? "with your shell in it, and goes there" : "with your shell in it", PW)
    } else if (k == "w") {
      PL[1] = BOLD fit(clean(R[r, 7]) " · " clean(R[r, 8]), PW) Z; y = 1
      m = split(R[r, 12], tl, RSEP)
      for (j = 1; j <= m && y < BH; j++) {
        if (tl[j] == "") continue
        split(tl[j], tf, GS)
        PL[++y] = (tf[4] == 1 ? YEL "●" Z : " ") " " fit(clean(tf[1]), 16) "  " (tf[3] == "runs" ? "" : DIM) fit(clean(tf[2]) (tf[3] == "runs" ? "" : (tf[2] == "" ? "" : " · ") tf[3]), PW - 20) Z
      }
      if (R[r, 15] != "" && y + 3 <= BH) {
        rn = R[r, 13]
        y++; PL[++y] = GREY cut("── " clean(rn) " " rep("─", PW), PW) Z
        nv = load(R[r, 15], BH - y)
        for (j = 1; j <= nv; j++) PL[++y] = cut(PV[j], PW)
      }
    } else {
      t = ttl(r)
      PL[1] = BOLD fit(clean(R[r, 11]) "/" clean(R[r, 7]) (t != "" ? " · " t : ""), PW) Z
      nv = load(R[r, 14], BH - 1)
      for (j = 1; j <= nv; j++) PL[j + 1] = cut(PV[j], PW)
    }
  }
  if (PW > 0) {
    LN[2] = GREY rep("─", LW) "┬" rep("─", PW) Z
    for (y = 1; y <= BH; y++) LN[y + 2] = BL[y] GREY "│" Z PL[y]
    LN[H - nf] = GREY rep("─", LW) "┴" rep("─", PW) Z
  } else {
    LN[2] = GREY rep("─", W) Z
    for (y = 1; y <= BH; y++) LN[y + 2] = BL[y]
    LN[H - nf] = GREY rep("─", W) Z
  }

  for (i = 1; i <= nf; i++) LN[H - nf + i] = FT[i]
  if (ENVIRON["PROMPT"] != "") LN[H - nf + 1] = YEL BOLD fit(" " (ENVIRON["MSG"] != "" ? clean(ENVIRON["MSG"]) " · " : "") clean(ENVIRON["PROMPT"]), W) Z
  else if (ENVIRON["MSG"] != "") LN[H - nf + 1] = BOLD fit(" " clean(ENVIRON["MSG"]), W) Z
  if (RW < 24 || RH < 8) {
    if (RW < 1) RW = 1; if (RH < 1) RH = 1
    split("", LN); H = RH
    LN[1] = BOLD cut(n ? " " clean(R[O[sel], 7]) (ttl(O[sel]) != "" ? " · " ttl(O[sel]) : "") : " nothing here", RW) Z
    LN[2] = GREY cut(" " (n ? sel "/" n " " : "") "↑↓ enter esc", RW) Z
    LN[3] = GREY cut(" (a bigger window shows all)", RW) Z
    if (ENVIRON["PROMPT"] != "" || ENVIRON["MSG"] != "") LN[RH] = YEL BOLD cut(" " clean(ENVIRON["PROMPT"] != "" ? ENVIRON["PROMPT"] : ENVIRON["MSG"]), RW) Z
  }
  out = E "H"
  for (y = 1; y <= H; y++) out = out E "2K" LN[y] (y < H ? "\r\n" : "")
  printf "\033[?2026h%s\033[?2026l", out
}
