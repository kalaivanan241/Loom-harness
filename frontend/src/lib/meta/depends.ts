/**
 * Evaluate `depends_on`, `mandatory_depends_on` and `read_only_depends_on`
 * expressions WITHOUT `eval`/`new Function`.
 *
 * DocType metadata can come from apps, Customize Form or the AI assistant,
 * so these expressions are data, not code. The grammar covers what
 * conditions need:
 *
 *   fieldname                     truthiness of doc.fieldname
 *   eval:doc.status == "Open"     comparisons: == != === !== < <= > >=
 *   eval:doc.a && !doc.b || ...   && || ! and parentheses
 *   eval:doc.qty > 10             number, string, true/false/null literals
 *   eval:["A","B"].includes(doc.x)  array literal .includes(...)
 *
 * Anything else (function calls, assignment, property access other than
 * `doc.<field>`) makes the whole expression false.
 */

type Doc = Record<string, unknown>;

type Token =
  | { t: "num"; v: number }
  | { t: "str"; v: string }
  | { t: "id"; v: string }
  | { t: "op"; v: string };

const OPS = ["===", "!==", "==", "!=", "<=", ">=", "&&", "||", "<", ">", "!", "(", ")", ".", "[", "]", ","];

function tokenize(src: string): Token[] {
  const out: Token[] = [];
  let i = 0;
  while (i < src.length) {
    const c = src.charAt(i);
    if (/\s/.test(c)) {
      i++;
      continue;
    }
    if (c === '"' || c === "'") {
      let j = i + 1;
      let s = "";
      while (j < src.length && src.charAt(j) !== c) {
        if (src.charAt(j) === "\\" && j + 1 < src.length) {
          s += src.charAt(j + 1);
          j += 2;
        } else {
          s += src.charAt(j++);
        }
      }
      if (j >= src.length) throw new Error("unterminated string");
      out.push({ t: "str", v: s });
      i = j + 1;
      continue;
    }
    const num = /^\d+(\.\d+)?/.exec(src.slice(i));
    if (num) {
      out.push({ t: "num", v: Number(num[0]) });
      i += num[0].length;
      continue;
    }
    const id = /^[A-Za-z_][A-Za-z0-9_]*/.exec(src.slice(i));
    if (id) {
      out.push({ t: "id", v: id[0] });
      i += id[0].length;
      continue;
    }
    const op = OPS.find((o) => src.startsWith(o, i));
    if (!op) throw new Error(`unexpected '${c}'`);
    out.push({ t: "op", v: op });
    i += op.length;
  }
  return out;
}

class Parser {
  private pos = 0;
  private tokens: Token[];
  private doc: Doc;

  constructor(tokens: Token[], doc: Doc) {
    this.tokens = tokens;
    this.doc = doc;
  }

  parse(): unknown {
    const v = this.or();
    if (this.pos !== this.tokens.length) throw new Error("trailing input");
    return v;
  }

  private peek(): Token | undefined {
    return this.tokens[this.pos];
  }

  private eat(v: string): boolean {
    const t = this.peek();
    if (t && t.t === "op" && t.v === v) {
      this.pos++;
      return true;
    }
    return false;
  }

  private expect(v: string) {
    if (!this.eat(v)) throw new Error(`expected '${v}'`);
  }

  private or(): unknown {
    let left = this.and();
    while (this.eat("||")) {
      const right = this.and();
      left = Boolean(left) || Boolean(right);
    }
    return left;
  }

  private and(): unknown {
    let left = this.comparison();
    while (this.eat("&&")) {
      const right = this.comparison();
      left = Boolean(left) && Boolean(right);
    }
    return left;
  }

  private comparison(): unknown {
    const left = this.unary();
    const t = this.peek();
    if (t?.t === "op" && ["==", "!=", "===", "!==", "<", "<=", ">", ">="].includes(t.v)) {
      this.pos++;
      const right = this.unary();
      return compare(left, t.v, right);
    }
    return left;
  }

  private unary(): unknown {
    if (this.eat("!")) return !this.unary();
    return this.postfix(this.primary());
  }

  private postfix(value: unknown): unknown {
    // [ ... ].includes(x)
    if (Array.isArray(value) && this.eat(".")) {
      const name = this.peek();
      if (name?.t !== "id" || name.v !== "includes") throw new Error("only .includes is allowed");
      this.pos++;
      this.expect("(");
      const arg = this.or();
      this.expect(")");
      return value.some((v) => looseEqual(v, arg));
    }
    return value;
  }

  private primary(): unknown {
    const t = this.peek();
    if (!t) throw new Error("unexpected end");
    this.pos++;
    if (t.t === "num" || t.t === "str") return t.v;
    if (t.t === "op" && t.v === "(") {
      const v = this.or();
      this.expect(")");
      return v;
    }
    if (t.t === "op" && t.v === "[") {
      const items: unknown[] = [];
      if (!this.eat("]")) {
        do items.push(this.or());
        while (this.eat(","));
        this.expect("]");
      }
      return items;
    }
    if (t.t === "id") {
      if (t.v === "true") return true;
      if (t.v === "false") return false;
      if (t.v === "null" || t.v === "undefined") return null;
      if (t.v === "doc") {
        this.expect(".");
        const field = this.peek();
        if (field?.t !== "id") throw new Error("expected a field name");
        this.pos++;
        return this.doc[field.v] ?? null;
      }
      // A bare identifier is a field name.
      return this.doc[t.v] ?? null;
    }
    throw new Error("unexpected token");
  }
}

function looseEqual(a: unknown, b: unknown): boolean {
  if (a === null || a === undefined || a === "") return b === null || b === undefined || b === "";
  if (typeof a === "number" || typeof b === "number") return Number(a) === Number(b);
  if (typeof a === "boolean" || typeof b === "boolean") return Boolean(a) === Boolean(b);
  return String(a) === String(b);
}

function compare(a: unknown, op: string, b: unknown): boolean {
  switch (op) {
    case "==":
    case "===":
      return looseEqual(a, b);
    case "!=":
    case "!==":
      return !looseEqual(a, b);
    default: {
      const x = Number(a);
      const y = Number(b);
      if (Number.isNaN(x) || Number.isNaN(y)) return false;
      return op === "<" ? x < y : op === "<=" ? x <= y : op === ">" ? x > y : x >= y;
    }
  }
}

function truthy(v: unknown): boolean {
  if (Array.isArray(v)) return v.length > 0;
  if (v === "0") return false;
  return Boolean(v);
}

export function evaluateCondition(expr: string | null | undefined, doc: Doc): boolean {
  if (!expr || !expr.trim()) return false;
  const src = expr.trim().replace(/^eval:/, "");
  try {
    return truthy(new Parser(tokenize(src), doc).parse());
  } catch {
    return false;
  }
}
