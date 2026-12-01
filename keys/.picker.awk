# .picker.awk: one frame of .picker. Its rows are in the file ROWS, a line a row, of tab-separated
# fields: 1 key, 2 order (a tab's number, in the viewer's order), 3 want (0 a notice, 1 idle, 2 runs,
# 3 ended), 4 an unseen notice (1), 5 shown now (1), 6 name, 7 title, 8 where (a tab's directory; a
# workspace's tabs), 9 state (a workspace's: runs or ended), 10 directory, 11 a workspace's tabs
# (NAME GS TITLE GS STATE GS NOTICE, each ended by RS), 12 the directory of its newest pane. The
# directories are not taken as they are: a row's is IN (the folder of the rows) / its key, and its
# newest pane's that / the last name of field 12. The rest is told by the environment: MODE
# (t tabs, o grid, w workspaces), SEL (the key chosen), DEF (the key chosen if none is), OP (a move),
# FILTERING (1 while / is open), F (the filter), COLS, LINES (below 24 columns or 8 lines, a frame
# of what is chosen alone, as much as fits), WSNAME, POS (the shown tab's place),
# NT, NWL, NWA, KEYS (the key scripts: NAME GS CAPTION, each ended by RS), PROMPT, MSG. It writes to
# STATE what is chosen then: key, directory, how many rows, title, shown now, want (or `new`: the
# row of a name typed that no row has, to start), and the next tab after it that wants you.
# Run with LC_ALL=C: text is measured and cut by its UTF-8 characters here, the same in any awk,
# and a character as wide as two columns (East Asian, most emoji) counts two: a row too wide would
# wrap, and scroll the frame.
function clean(s) { gsub(/[\001-\037\177]/, " ", s); return s }
# Whether two names are one: as text (a field and an environment's value that look like numbers
# are compared as numbers otherwise, and 1 would be 01).
function same(a, b) { return ("" a) == ("" b) }
# The columns of the character that begins at byte i of s (a lead byte): 1 or 2.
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
  cp = (b0 % 8) * 262144 + b1 * 4096 + b2 * 64 + ORD[substr(s, i + 3, 1)] % 64
  return ((cp >= 127744 && cp <= 129791) || (cp >= 131072 && cp <= 262141)) ? 2 : 1
}
function ulen(s,   i, l, c, b) {
  l = length(s); if (s ~ /^[ -~]*$/) return l
  c = 0
  for (i = 1; i <= l; i++) { b = ORD[substr(s, i, 1)]; if (b < 128) c++; else if (b >= 192) c += wide(s, i) }
  return c
}
# s cut to at most w columns (a wide character that would cross the edge is left out).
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
# s in exactly w columns: cut, with an ellipsis, or padded.
function fit(s, w,   l) {
  if (w <= 0) return ""
  l = ulen(s)
  if (l > w) { s = ucut(s, w - 1) "…"; l = ulen(s) }
  return s substr(SP, 1, w - l)
}
# The same, cut with no ellipsis (a screen's line).
function cut(s, w) { s = ucut(s, w); return s substr(SP, 1, w - ulen(s)) }
function rep(s, w,   t) { t = ""; while (w-- > 0) t = t s; return t }
function subseq(h, f,   i, j, lh, lf) {
  lh = length(h); lf = length(f); j = 1
  for (i = 1; i <= lh && j <= lf; i++) if (substr(h, i, 1) == substr(f, j, 1)) j++
  return j > lf
}
# How well a row matches the filter: 0 best, -1 not at all.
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
# The last k lines of a pane's screen, but its blank last ones: PV[1..], how many returned.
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
# A tab's title, and how it ended if it did.
function ttl(r,   t) {
  t = clean(R[r, 7])
  if (mode != "w" && R[r, 9] != "runs" && R[r, 9] != "") t = (t == "" ? "" : t " · ") R[r, 9]
  return t
}
function tag(t, on) { hp = hp " " t "  "; hs = hs (on ? REV " " t " " Z " " : GREY " " t " " Z " ") }
# The grid's cell of row idx, in column j: CL[j, 0 .. CH-1].
function cell(idx, j,   r, on, b, t, lab, q, nv) {
  if (idx > n) { for (q = 0; q < CH; q++) CL[j, q] = substr(SP, 1, CW); return }
  r = O[idx]; on = idx == sel; b = on ? E "1;36m" : GREY
  t = ttl(r)
  lab = ucut(" " R[r, 2] " " (R[r, 4] == 1 ? "● " : "") clean(R[r, 6]) (t != "" ? " · " t : "") " ", CW - 2)
  CL[j, 0] = b "┌" Z (on ? REV : BOLD) lab Z b rep("─", CW - 2 - ulen(lab)) "┐" Z
  nv = load(R[r, 10], CH - 2)
  for (q = 1; q <= CH - 2; q++)
    CL[j, q] = b "│" Z (R[r, 3] == 3 ? DIM : "") cut(q <= nv ? PV[q] : "", CW - 2) Z b "│" Z
  CL[j, CH - 1] = b "└" rep("─", CW - 2) "┘" Z
}
# The key strip: items (KEY GS WORDS) laid out in lines of the screen's width, FT[1..], how many.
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
  mode = ENVIRON["MODE"]; W = ENVIRON["COLS"] + 0; H = ENVIRON["LINES"] + 0
  # (Too small for the frame: what is chosen is still worked out at the least size, but drawn at the
  # real one, at the end.)
  RW = W; RH = H
  if (W < 24) W = 24; if (W > 400) W = 400; if (H < 8) H = 8
  typed = ENVIRON["F"]; F = tolower(typed); want = ENVIRON["SEL"]; op = ENVIRON["OP"]; filtering = ENVIRON["FILTERING"] == 1
  rows = ENVIRON["ROWS"]; n = 0; hid = 0; taken = 0
  while ((getline line < rows) > 0) {
    if (split(line, x, "\t") != 12 || x[1] !~ /^[A-Za-z0-9_][A-Za-z0-9._-]*$/) continue
    x[10] = ENVIRON["IN"] "/" x[1]
    if (x[12] != "") { nb = x[12]; sub(/.*\//, "", nb); x[12] = nb ~ /^[A-Za-z0-9_][A-Za-z0-9._-]*$/ ? x[10] "/" nb : "" }
    if (same(x[1], typed)) taken = 1
    # (The ended workspaces are many, and wanted seldom: they are left out until you filter.)
    if (mode == "w" && F == "" && x[3] == 3 && x[5] != 1) { hid++; continue }
    s = score(tolower(x[6]), tolower(x[7] " " x[8]))
    if (s < 0) continue
    n++; for (i = 1; i <= 12; i++) R[n, i] = x[i]; S[n] = s
  }
  close(rows)
  # A name typed that no row has: the last row, which starts a tab or workspace of that name.
  if (mode != "o" && !taken && typed ~ /^[A-Za-z0-9_][A-Za-z0-9._-]*$/ && length(typed) <= 64) {
    n++; for (i = 1; i <= 12; i++) R[n, i] = ""; R[n, 1] = typed; R[n, 3] = "new"; S[n] = 99
  }
  # (Sorted by how well they match, else as they came: in the viewer's order, or newest first.)
  for (i = 1; i <= n; i++) O[i] = i
  for (i = 2; i <= n; i++) { v = O[i]; j = i - 1; while (j >= 1 && S[O[j]] > S[v]) { O[j + 1] = O[j]; j-- } O[j + 1] = v }
  # (Chosen first: the tab shown (DEF), else the first row that is not what is shown, so that enter
  # goes somewhere; the row that starts a new one only if nothing else matches.)
  sel = 0
  for (i = 1; i <= n; i++) if (want != "" && same(R[O[i], 1], want)) sel = i
  if (!sel && want == "") for (i = 1; i <= n; i++) if (ENVIRON["DEF"] != "" && same(R[O[i], 1], ENVIRON["DEF"])) sel = i
  if (!sel) { sel = 1; for (i = n; i >= 1; i--) if (R[O[i], 5] != 1 && R[O[i], 3] != "new") sel = i }

  # The foot: a question or a word, then the keys (those of the key scripts in the tab views, then
  # the picker's own).
  m = 0
  if (mode == "w") {
    split("↑↓" GS "move|enter" GS "go|→" GS "its tabs|/" GS "filter" (hid ? " (the " hid " ended too)" : "") "|x" GS "close|," GS "rename|C-d" GS "remove the ended|tab" GS "views|esc" GS "leave", it2, "|")
    for (i = 1; i in it2; i++) it[++m] = it2[i]
  } else {
    nk = split(ENVIRON["KEYS"], ks, RSEP); dg = ""
    for (i = 1; i <= nk; i++) {
      if (ks[i] == "") continue
      split(ks[i], p, GS)
      # (The digits are one item: `1-9 tab N`.)
      if (p[1] ~ /^[0-9]$/) { if (dg == "") { dg = p[1]; dc = p[2]; sub(/[0-9]+$/, "N", dc); it[++m] = ""; dm = m } last = p[1]; it[dm] = dg (last != dg ? "-" last : "") GS dc; continue }
      it[++m] = ks[i]
    }
    split("↑↓" GS "move|enter" GS "go|," GS "rename|space" GS "next ●|tab" GS "views|esc" GS "leave", it2, "|")
    for (i = 1; i in it2; i++) it[++m] = it2[i]
  }
  nf = strip(m, it); if (nf > 4) nf = 4
  BH = H - 3 - nf

  if (mode == "o") {
    C = int(W / 34); if (C < 1) C = 1
    RR = int((n + C - 1) / C); mx = int(BH / 5); if (mx < 1) mx = 1; if (RR > mx) RR = mx; if (RR < 1) RR = 1
    CH = int(BH / RR); CW = int(W / C); per = C * RR; step = C
  } else { per = BH; step = 1 }
  if (op == "up") sel -= step; else if (op == "down") sel += step
  else if (op == "left" && mode == "o") sel--; else if (op == "right" && mode == "o") sel++
  else if (op == "pgup") sel -= per; else if (op == "pgdn") sel += per
  else if (op == "home") sel = 1; else if (op == "end") sel = n
  if (sel > n) sel = n; if (sel < 1) sel = 1
  # The next tab after the chosen one that wants you: one with a notice, else an idle one.
  nx = ""
  if (mode != "w") for (pass = 0; pass <= 1 && nx == ""; pass++) for (i = 1; i < n && nx == ""; i++) {
    r = O[(sel - 1 + i) % n + 1]; if (R[r, 3] == pass && R[r, 5] != 1) nx = R[r, 1]
  }
  st = ENVIRON["STATE"]
  if (n) { r = O[sel]; print R[r, 1] > st; print R[r, 10] > st; print n > st; print clean(R[r, 7]) > st; print R[r, 5] > st; print R[r, 3] > st }
  else { print "" > st; print "" > st; print 0 > st; print "" > st; print 0 > st; print 3 > st }
  print nx > st
  close(st)

  # The head: where, the three views (the one shown in reverse), the filter.
  hp = " " clean(ENVIRON["WSNAME"]) (ENVIRON["POS"] != "" ? " · " ENVIRON["POS"] : "") "   "; hs = BOLD hp Z
  # (Each view with its key.)
  tag("w tabs " ENVIRON["NT"], mode == "t"); tag("g grid", mode == "o"); tag("s workspaces" (ENVIRON["NWA"] != "" ? " " ENVIRON["NWL"] "/" ENVIRON["NWA"] : ""), mode == "w")
  right = filtering ? "filter: " clean(typed) "▏" : "/ filter"
  gap = W - ulen(hp) - ulen(right) - 1
  if (gap >= 1) LN[1] = hs substr(SP, 1, gap) (filtering ? BOLD : GREY) right Z
  else LN[1] = cut(hp, W)

  LW = W; PW = 0
  if (mode == "o") {
    LN[2] = GREY rep("─", W) Z; y = 2
    first = int((sel - 1) / per) * per + 1
    for (rr = 0; rr < RR; rr++) {
      for (j = 0; j < C; j++) cell(first + rr * C + j, j)
      for (q = 0; q < CH; q++) { L = ""; for (j = 0; j < C; j++) L = L CL[j, q]; LN[++y] = L }
    }
    if (n == 0) LN[3] = "  " (F == "" ? "no tabs here" : "nothing matches")
    LN[H - nf] = GREY rep("─", W) Z
  } else {
    if (W >= 72) { LW = int(W * 0.45); if (LW < 36) LW = 36; PW = W - LW - 1 }
    top = int((sel - 1) / BH) * BH
    pre = mode == "t" ? 7 : 4
    nw = 4; tw = 0
    for (i = 1; i <= n; i++) { r = O[i]; if (R[r, 3] == "new") continue; l = ulen(clean(R[r, 6])); if (l > nw) nw = l; l = ulen(ttl(r)); if (l > tw) tw = l }
    if (nw > 18) nw = 18; if (nw > int(LW / 3)) nw = int(LW / 3)
    room = LW - pre - nw - 2
    if (tw > int(room * 0.6)) tw = int(room * 0.6)
    ww = room - tw - 2; if (ww < 0) ww = 0
    for (y = 1; y <= BH; y++) {
      i = top + y
      if (i <= n) {
        r = O[i]
        if (R[r, 3] == "new") {
          L = fit("  + new " (mode == "w" ? "workspace " : "tab ") clean(R[r, 1]), LW)
          L = (i == sel ? REV "▌" substr(L, 2) : GRN L) Z; BL[y] = L; continue
        }
        num = mode == "t" ? sprintf("%2s ", R[r, 2]) : ""
        m1 = R[r, 4] == 1 ? "●" : " "; m2 = R[r, 5] == 1 ? "*" : " "
        nm = fit(clean(R[r, 6]), nw); tt = fit(ttl(r), tw); wh = fit(clean(R[r, 8]), ww)
        if (i == sel) L = REV "▌" num m1 m2 " " nm "  " tt "  " wh Z
        else {
          d = R[r, 3] == 3 ? DIM : ""
          L = " " GREY num Z YEL m1 Z CYAN m2 Z " " d BOLD nm Z d "  " (R[r, 3] == 1 ? GRN : "") tt Z d "  " GREY wh Z
        }
      } else if (y == 1 && n == 0) L = fit("  " (F != "" ? "nothing matches" : mode == "w" ? "no workspace runs (/ finds the ended)" : "no tabs here"), LW)
      else L = substr(SP, 1, LW)
      BL[y] = L
    }
    split("", PL)
    if (PW > 0 && n > 0) {
      r = O[sel]
      if (R[r, 3] == "new") {
        PL[1] = BOLD fit("enter starts " (mode == "w" ? "a workspace" : "a tab") " called " clean(R[r, 1]), PW) Z
        PL[2] = fit(mode == "w" ? "with your shell in it, and goes there" : "with your shell in it", PW)
      } else if (mode == "w") {
        PL[1] = BOLD fit(clean(R[r, 6]) " · " clean(R[r, 7]), PW) Z; y = 1
        m = split(R[r, 11], tl, RSEP)
        for (j = 1; j <= m && y < BH; j++) {
          if (tl[j] == "") continue
          split(tl[j], tf, GS)
          PL[++y] = (tf[4] == 1 ? YEL "●" Z : " ") " " fit(clean(tf[1]), 16) "  " (tf[3] == "runs" ? "" : DIM) fit(clean(tf[2]) (tf[3] == "runs" ? "" : (tf[2] == "" ? "" : " · ") tf[3]), PW - 20) Z
        }
        if (R[r, 12] != "" && y + 3 <= BH) {
          rn = R[r, 12]; sub(/.*\//, "", rn)
          y++; PL[++y] = GREY cut("── " clean(rn) " " rep("─", PW), PW) Z
          nv = load(R[r, 12], BH - y)
          for (j = 1; j <= nv; j++) PL[++y] = cut(PV[j], PW)
        }
      } else {
        t = ttl(r)
        PL[1] = BOLD fit(clean(R[r, 6]) (t != "" ? " · " t : ""), PW) Z
        nv = load(R[r, 10], BH - 1)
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
  }
  for (i = 1; i <= nf; i++) LN[H - nf + i] = FT[i]
  # (A question, or a word, takes the foot's first line.)
  if (ENVIRON["PROMPT"] != "") LN[H - nf + 1] = YEL BOLD fit(" " (ENVIRON["MSG"] != "" ? clean(ENVIRON["MSG"]) " · " : "") clean(ENVIRON["PROMPT"]), W) Z
  else if (ENVIRON["MSG"] != "") LN[H - nf + 1] = BOLD fit(" " clean(ENVIRON["MSG"]), W) Z
  if (RW < 24 || RH < 8) {
    # (Too small: the chosen row, and how to see more, each line cut to the screen, as many as it has.)
    if (RW < 1) RW = 1; if (RH < 1) RH = 1
    split("", LN); H = RH
    LN[1] = BOLD cut(n ? " " clean(R[O[sel], 1]) (ttl(O[sel]) != "" ? " · " ttl(O[sel]) : "") : " nothing here", RW) Z
    LN[2] = GREY cut(" " (n ? sel "/" n " " : "") "↑↓ enter esc", RW) Z
    LN[3] = GREY cut(" (a bigger window shows all)", RW) Z
    if (ENVIRON["PROMPT"] != "" || ENVIRON["MSG"] != "") LN[RH] = YEL BOLD cut(" " clean(ENVIRON["PROMPT"] != "" ? ENVIRON["PROMPT"] : ENVIRON["MSG"]), RW) Z
  }
  out = E "H"
  # (Each line is cleared before it is drawn: cleared after, a line as wide as the screen would lose its last column.)
  for (y = 1; y <= H; y++) out = out E "2K" LN[y] (y < H ? "\r\n" : "")
  # (In one piece, mode 2026: a frame is seen whole or not at all, never half drawn.)
  printf "\033[?2026h%s\033[?2026l", out
}
