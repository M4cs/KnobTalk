"""Score possible spoken edits, keep ordinary dictation streaming, limit edits to this take."""

import logging
import re
import time

from engine import BASE, np, ort
from tokenizers import Tokenizer

COUNT = "one two three four five six seven eight nine ten".split()
N = {word: i + 1 for i, word in enumerate(COUNT)}
N.update({str(i): i for i in range(1, 11)})
DELETE = re.compile(
    r"(?:(?:hey|actually|please|wait|uh|um|d|can you|could you) )*(?:delete|remove|erase|take out) (?:the )?(?:last|previous) (?:("
    + ("|".join(N))
    + r") )?words?(?: please)?$"
)
CANCEL = re.compile(
    r"(?:no |nah |actually |wait )+(?:i think )?(?:(?:that|this|it) (?:would|should|will) be (?:fine|enough|okay|good)|never mind|forget (?:it|that)|scratch that|leave it|that s (?:fine|enough|good))$"
)
ABANDON = re.compile(
    r"\b(?:(?:and|then|also|um|uh) )*(?:(?:it|that) (?:would|could) be (?:really )?(?:nice|great|good) (?:if|to)(?: we| you| i)?|(?:i|we) (?:also )?(?:want to|could|should|were going to)|can we|could we|what if(?: we)?|and then also)$"
)
MENTION = re.compile(
    r"\b(?:say|says|said|saying|quote|literal|literally|example|phrase|command|means|hear|heard|write|type|dictate|transcribe|called|named|if i|when i|how to|going to|want to|don t|not|should|will|would|never|must|to)\b(?: \w+){0,4}$"
)
START = {
    "hey",
    "actually",
    "wait",
    "please",
    "delete",
    "remove",
    "erase",
    "scratch",
    "undo",
    "no",
    "nah",
    "take",
    "could",
    "can",
    "d",
}
PARTS = (
    START
    | set(N)
    | set(
        "i think would should will it this that the be fine okay good enough leave forget out last previous word words you uh um never mind s".split()
    )
)


def tokens(s):
    return re.sub(r"[^\w]+", " ", s.casefold()).strip()


class Judge:
    def __init__(self):
        opts = ort.SessionOptions()
        opts.intra_op_num_threads = 2
        opts.inter_op_num_threads = 1
        opts.add_session_config_entry("session.intra_op.allow_spinning", "0")
        d = BASE / "intent"
        self.encoder = ort.InferenceSession(
            str(d / "model_qint8_avx512_vnni.onnx"),
            sess_options=opts,
            providers=["CPUExecutionProvider"],
        )
        self.tokenizer = Tokenizer.from_file(str(d / "tokenizer.json")).compile()
        self.samples = {
            "delete": [
                "delete the last three words",
                "actually erase the previous word",
                "hey remove the last five words please",
                "can you take out the last two words",
                "delete last word",
                "please delete the last 3 words",
            ],
            "cancel": [
                "it would be nice if no i think that would be fine",
                "i want to actually forget that",
                "could we no never mind",
                "i think i should wait scratch that",
                "what if we no that should be enough",
                "and then also it would be nice if no that would be fine",
            ],
            "text": [
                "he said delete the last three words",
                "if i say delete the last word",
                "the command to remove words",
                "i want to know how to delete a word",
                "no i think that would be fine",
                "it would be nice if we could do that",
                "the last three words of a sentence",
            ],
        }
        self.vectors = {
            key: np.stack([self.embed(x) for x in rows])
            for key, rows in self.samples.items()
        }

    def embed(self, s):
        ids = np.array([x for x in self.tokenizer.encode(s).ids if x], dtype=np.int64)[
            None, :
        ]
        y = self.encoder.run(
            None,
            dict(
                input_ids=ids,
                attention_mask=np.ones_like(ids),
                token_type_ids=np.zeros_like(ids),
            ),
        )[0][0].mean(0)
        return y / (np.linalg.norm(y) + 1e-10)

    def score(self, s, kind):
        y = self.embed(s)
        scores = {k: float(np.max(m @ y)) for k, m in self.vectors.items()}
        return scores[kind], scores[kind] - scores["text"]


def command(text, prior, judge):
    s = tokens(text)
    before = tokens(prior[-140:])
    if text.lstrip().startswith(('"', "“")):
        return None
    m = DELETE.fullmatch(s)
    if m:
        if MENTION.search(before) and not re.search(r"[.!?]\s*$", prior):
            return None
        if re.search(
            r"\b(?:say|says|said|quote|example|command|phrase|dictate|transcribe)\b(?: \w+){0,3}$",
            before,
        ):
            return None
        score, margin = judge.score(s, "delete")
        if score < 0.60 or margin < -0.045:
            return None
        count = N.get(m[1], 1)
        matches = list(re.finditer(r"\S+", prior))
        if len(matches) < count:
            return None
        return prior[: matches[-count].start()].rstrip()
    if CANCEL.fullmatch(s):
        m = ABANDON.search(before)
        if not m:
            return None
        score, margin = judge.score(m[0] + " " + s, "cancel")
        if score < 0.65 or margin < 0.005:
            return None
        start = list(re.finditer(r"\w+", prior))[-len(m[0].split())].start()
        if MENTION.search(tokens(prior[:start])):
            return None
        return prior[:start].rstrip(" ,;:-")
    return None


LEAD = r"(?:(?:hey|actually|please|wait|uh|um|d|can you|could you) )*"
VERB = r"(?:delete|remove|erase|take out)"
ANCHOR = re.compile(
    LEAD
    + VERB
    + r" (?:everything |all )?(?P<op>back to|back up to|up to|upto|until|after|from|through|back through|starting (?:at|from)) (?:where i said |when i said |the (?:word|phrase) )?(?P<key>.+)$"
)
UNIT = re.compile(
    LEAD
    + VERB
    + r" (?:the )?(?:last|previous) (?:(\w+) )?(word|sentence|line)s?(?: please)?$"
)
FIX = re.compile(r"(?i)\b(?:sorry|i mean|no wait)[,. !:\-]+not\b[ ,.:!-]*")
N.update({"a": 1, "to": 2, "two": 2, "too": 2, "for": 4, "four": 4, "ate": 8})
START.update(["sorry", "replace", "change", "swap"])
START.add("i")
PARTS.update(
    "replace change swap up to back through until starting at after upto everything all from sentence sentences line lines for too ate sorry not mean".split()
)
PARTS.update(str(i) for i in range(11, 51))
PREP = re.compile(
    LEAD
    + VERB
    + r" (?:(?:everything|all) )?(?:back|up|upto|until|from|after|through|starting)\b"
)
SWAP = re.compile(LEAD + r"(replace|change|swap)\b")


def terms(text):
    return list(re.finditer(r"[^\W_]+(?:['’][^\W_]+)*", text, re.UNICODE))


def key(word):
    word = word.casefold().replace("’", "'")
    return str(COUNT.index(word) + 1) if word in COUNT else word


def series(text):
    return [key(v.group()) for v in terms(text)]


def quoted(text, prior):
    if text.lstrip().startswith(('"', "“")):
        return True
    if prior.endswith(('"', "“", "'")):
        return True
    before = tokens(prior[-130:])
    if re.search(
        r"\b(?:say|says|said|saying|quote|example|command|phrase|dictate|transcribe|literally|type|called)\b(?: \w+){0,4}$",
        before,
    ):
        return True
    return bool(MENTION.search(before) and not re.search(r"[.!?]\s*$", prior))


def correction(prior, phrase):
    # Only revise an exact repeated suffix after an explicit "sorry, not ...".
    m = FIX.match(phrase.strip())
    if not m:
        return
    rest = phrase.strip()[m.end() :]
    if not rest:
        return
    source = terms(prior)
    left = series(prior)
    matches = terms(rest)
    right = series(rest)
    for n in range(min(8, len(left), len(right) - 1), 0, -1):
        if left[-n:] != right[:n]:
            continue
        replacement = rest[matches[n].start() :].strip()
        replacement = re.sub(
            r"^(?:i mean|i meant|make that|it should be|but rather|rather)\s+",
            "",
            replacement,
            flags=re.I,
        )
        if not replacement or len(replacement) > 180:
            return
        if (
            len(left) > n
            and replacement[0].isupper()
            and replacement.split()[0].casefold().rstrip(",.!?") in COUNT
        ):
            replacement = replacement[0].lower() + replacement[1:]
        return prior[: source[-n].start()] + replacement


def substitution(text, prior):
    words = terms(text)
    verb = next(
        (
            i
            for i, w in enumerate(words)
            if w.group().casefold() in ("replace", "swap", "change")
        ),
        None,
    )
    if verb is None:
        return None
    joins = {
        "replace": ("with", "by"),
        "change": ("to", "into", "with"),
        "swap": ("with", "for"),
    }[words[verb].group().casefold()]
    source = terms(prior)
    hay = series(prior)
    saw_join = False
    for sep in range(len(words) - 2, verb + 1, -1):
        if words[sep].group().casefold() not in joins:
            continue
        saw_join = True
        needle = [key(w.group()) for w in words[verb + 1 : sep]]
        choices = [needle]
        if needle[:2] in [["the", "phrase"], ["the", "words"], ["the", "word"]]:
            choices.append(needle[2:])
        for phrase in choices:
            if not 1 <= len(phrase) <= 16:
                continue
            for i in range(len(hay) - len(phrase), -1, -1):
                if hay[i : i + len(phrase)] != phrase:
                    continue
                a, b = source[i].start(), source[i + len(phrase) - 1].end()
                replacement = text[words[sep].end() :].strip(' ,:;.!?…“”"')
                if not replacement or len(replacement) > 220:
                    return None
                if not prior[:a].strip() or prior[:a].rstrip().endswith(
                    (".", "?", "!")
                ):
                    replacement = replacement[0].upper() + replacement[1:]
                return prior[:a] + replacement + prior[b:]
    return prior if saw_join and words[verb].group().casefold() == "replace" else None


def resolve(text, prior, judge):
    if not prior or quoted(text, prior):
        return None
    s = tokens(text)
    if SWAP.match(s):
        return substitution(text, prior)
    if FIX.match(text.strip()):
        return correction(prior, text)
    if CANCEL.fullmatch(s):
        return command(text, prior, judge)
    m = ANCHOR.fullmatch(s)
    if m:
        needle = series(m["key"])
        if not needle or len(needle) > 14:
            return None
        hits = terms(prior)
        hay = series(prior)
        # Match on whole tokens. A final occurrence with no following text is a no-op.
        for i in range(len(hay) - len(needle), -1, -1):
            if hay[i : i + len(needle)] != needle:
                continue
            if m["op"] in (
                "from",
                "starting at",
                "starting from",
                "through",
                "back through",
            ):
                return prior[: hits[i].start()].rstrip()
            if i + len(needle) == len(hay):
                return prior
            end = hits[i + len(needle) - 1].end()
            punctuation = re.match(r"[.!?…]*", prior[end:])[0]
            return prior[:end] + punctuation
        return None
    m = UNIT.fullmatch(s)
    if m and m[2] != "line":
        number = m[1] or "one"
        count = int(number) if number.isdigit() else N.get(number, 0)
        if not 1 <= count <= 50:
            return None
        if m[2] == "word":
            score, margin = judge.score(s, "delete")
            if score < 0.54 or margin < -0.10:
                return None
            matches = list(re.finditer(r"\S+", prior))
            if len(matches) < count:
                return None
            return prior[: matches[-count].start()].rstrip()
    elif s in (
        "scratch that",
        "actually scratch that",
        "hey scratch that",
        "delete that last sentence",
    ):
        count = 1
    else:
        return None
    sentences = [0] + [v.end() for v in re.finditer(r"(?<=[.?!])\s+(?=\S)", prior)]
    if count <= len(sentences):
        return prior[: sentences[-count]].rstrip()
    return None


class Draft:
    def __init__(self, send, change, judge, miss=lambda: None, correct=None):
        self.send, self.change, self.judge, self.miss = send, change, judge, miss
        self.correct = correct
        self.locked = 0
        self.written = self.pending = ""
        self.undo = None
        self.last = 0
        self.scored = None

    def revise(self, old, new):
        """Re-parse only the changed tail, never replay a completed voice edit."""
        raw = self.written + self.pending
        if not old or not raw.endswith(old):
            return False
        cut = len(raw) - len(old)
        if cut < self.locked:
            return False
        # If an edit phrase is still tentative, parse it again from its start.
        pos = min(cut, len(self.written))
        prefix = self.written[:pos]
        tail = self.written[pos:]

        class Boundary(Exception):
            pass

        def stop(*args):
            raise Boundary

        trial = Draft(lambda s: None, stop, self.judge, stop)
        trial.written = prefix
        trial.undo = self.undo
        try:
            trial.feed(raw[pos:cut] + new)
        except Boundary:
            return False
        if not trial.written.startswith(prefix):
            return False
        replacement = trial.written[pos:]
        if tail != replacement:
            if replacement.startswith(tail):
                self.send(replacement[len(tail) :])
            elif not self.correct or not self.correct(tail, replacement, prefix[-64:]):
                return False
        self.written, self.pending = trial.written, trial.pending
        self.scored, self.last, self.undo = trial.scored, trial.last, trial.undo
        return True

    def append(self, s):
        if not self.written:
            s = s.lstrip()
        if s:
            self.send(s)
            self.written += s
            self.undo = None

    def consider(self):
        if not self.pending:
            return
        self.last = time.perf_counter()
        self.scored = resolve(self.pending, self.written, self.judge)

    def feed(self, chunk):
        if self.judge is None:
            self.append(chunk)
            return
        if not self.pending and not START.intersection(tokens(chunk).split()):
            self.append(chunk)
            return
        for bit in re.findall(r"\s*\S+", chunk):
            word = tokens(bit)
            if word == "d delete":
                word = "delete"
            if self.pending:
                s = tokens(self.pending)
                fixing = bool(FIX.match(self.pending.strip()))
                named = bool(PREP.match(s) or SWAP.match(s))
                if (
                    named
                    and re.search(r'[.!?][”"]?$', self.pending)
                    and resolve(self.pending, self.written, self.judge) is not None
                ):
                    self.flush()
                elif fixing and word == "sorry":
                    self.flush()
                elif (named or fixing) and len(s.split()) < 24:
                    self.pending += bit
                    continue
                elif word not in PARTS or len(s.split()) >= 18:
                    if re.search(r"[.!?]$", self.pending):
                        self.flush()
                    else:
                        self.append(self.pending)
                        self.pending = ""
                        self.scored = None
            if self.pending:
                self.pending += bit
                s = tokens(self.pending)
                if s.startswith(("can ", "could ")) and not re.match(
                    r"^(?:can|could) you(?: (?:please|delete|erase|remove|take|replace|change|swap)\b.*)?$",
                    s,
                ):
                    self.append(self.pending)
                    self.pending = ""
                elif s.startswith("i ") and not s.startswith("i mean"):
                    self.append(self.pending)
                    self.pending = ""
            elif (
                word in START
                and self.written
                and not (
                    word in ("no", "nah")
                    and not ABANDON.search(tokens(self.written[-140:]))
                )
            ):
                self.pending = bit
            elif word == "undo" and self.undo:
                self.pending = bit
            else:
                self.append(bit)
        self.consider()

    def tick(self):
        if not self.pending:
            return
        s = tokens(self.pending)
        delay = (
            1.4
            if PREP.match(s) or SWAP.match(s) or FIX.match(self.pending.strip())
            else 0.95
        )
        if time.perf_counter() - self.last > delay:
            self.flush()

    def flush(self):
        if not self.pending:
            return
        self.consider()
        text, target = self.pending, self.scored
        self.pending = ""
        self.scored = None
        s = tokens(text)
        if s == "undo that" and self.undo:
            old, new = self.undo
            if self.change(new, old) if new else self.send(old) is None:
                self.written = (
                    self.written[: -len(new)] if new else self.written
                ) + old
            self.undo = None
            self.locked = len(self.written)
            return
        if target is None:
            if (
                (ANCHOR.fullmatch(s) or UNIT.fullmatch(s))
                and self.written
                and not quoted(text, self.written)
            ):
                self.miss()
            else:
                self.append(text)
            return
        if target == self.written:
            self.locked = len(self.written)
            self.miss()
            return
        pos = 0
        for a, b in zip(target, self.written):
            if a != b:
                break
            pos += 1
        # Preserve complete word boundaries on a substitution.
        if pos < len(target):
            while pos and not self.written[pos - 1].isspace():
                pos -= 1
        old, new = self.written[pos:], target[pos:]
        if old and self.change(old, new):
            self.written = target
            self.undo = (old, new)
            logging.info("Verified voice edit applied")
        elif not old:
            self.append(new)
        else:
            logging.info("Voice edit skipped, field unverifiable")
        self.locked = len(self.written)
