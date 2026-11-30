/**
 * Helpers over the parse5 tree. parse5 implements the WHATWG HTML parsing
 * algorithm, so the tree it builds is the tree a browser builds from the same
 * string. Every walk here is iterative: hostile input can nest arbitrarily deep.
 */
import { html, parse, serialize, type DefaultTreeAdapterTypes } from 'parse5';

export type P5Node = DefaultTreeAdapterTypes.Node;
export type P5ChildNode = DefaultTreeAdapterTypes.ChildNode;
export type P5ParentNode = DefaultTreeAdapterTypes.ParentNode;
export type P5Element = DefaultTreeAdapterTypes.Element;
export type P5TextNode = DefaultTreeAdapterTypes.TextNode;

export const HTML_NS = html.NS.HTML;

export function isElement(node: P5Node): node is P5Element {
  return 'tagName' in node && typeof (node as { tagName?: unknown }).tagName === 'string';
}

export function isText(node: P5Node): node is P5TextNode {
  return node.nodeName === '#text';
}

export function childrenOf(node: P5Node): P5ChildNode[] {
  if (isElement(node) && node.tagName === 'template') {
    const content = (node as DefaultTreeAdapterTypes.Template).content;
    return content.childNodes;
  }
  return 'childNodes' in node ? node.childNodes : [];
}

/**
 * Parses `html` the way a browser parses an iframe document whose body is
 * `html`, and returns the `<body>` element.
 */
export function parseBody(html: string, asDocumentBody = false): P5Element {
  const doc = parse(asDocumentBody ? `<!DOCTYPE html><html><head></head><body>${html}` : html);
  const htmlEl = doc.childNodes.find((n): n is P5Element => isElement(n) && n.tagName === 'html');
  const body = htmlEl?.childNodes.find((n): n is P5Element => isElement(n) && n.tagName === 'body');
  if (body) return body;
  // A frameset document has no body: treat it as empty.
  const empty = parse('<!DOCTYPE html><html><head></head><body></body></html>');
  const h = empty.childNodes.find((n): n is P5Element => isElement(n) && n.tagName === 'html');
  return h!.childNodes.find((n): n is P5Element => isElement(n) && n.tagName === 'body')!;
}

/** Serializes the children of `node`. Callers bound the depth beforehand. */
export function serializeChildren(node: P5ParentNode): string {
  return serialize(node);
}

export function getAttr(el: P5Element, name: string): string | undefined {
  for (const attr of el.attrs) {
    if (attr.name === name && !attr.namespace) return attr.value;
  }
  return undefined;
}

export function setAttr(el: P5Element, name: string, value: string): void {
  for (const attr of el.attrs) {
    if (attr.name === name && !attr.namespace) {
      attr.value = value;
      return;
    }
  }
  el.attrs.push({ name, value });
}

export function removeChild(parent: P5ParentNode, child: P5ChildNode): void {
  const list = childrenOf(parent);
  const index = list.indexOf(child);
  if (index >= 0) list.splice(index, 1);
}

export function makeText(value: string, parent: P5ParentNode): P5TextNode {
  return { nodeName: '#text', value, parentNode: parent };
}

/** Concatenated text below `node`, bounded to `max` characters. Iterative. */
export function textContent(node: P5Node, max = Number.POSITIVE_INFINITY): string {
  let out = '';
  const stack: P5Node[] = [node];
  while (stack.length > 0 && out.length < max) {
    const current = stack.pop()!;
    if (isText(current)) {
      out += current.value;
      continue;
    }
    const kids = childrenOf(current);
    for (let i = kids.length - 1; i >= 0; i -= 1) stack.push(kids[i]!);
  }
  return out.length > max ? out.slice(0, max) : out;
}

/**
 * Visits every node below `root` in document order without recursion. The
 * visitor may return `'skip'` to not descend into an element; it must not
 * mutate the child list of any ancestor it has not yet finished.
 */
export function walk(
  root: P5ParentNode,
  visit: (node: P5ChildNode, depth: number) => 'skip' | void,
): void {
  const stack: Array<{ node: P5ChildNode; depth: number }> = [];
  const kids = childrenOf(root);
  for (let i = kids.length - 1; i >= 0; i -= 1) stack.push({ node: kids[i]!, depth: 1 });
  while (stack.length > 0) {
    const { node, depth } = stack.pop()!;
    if (visit(node, depth) === 'skip') continue;
    const children = childrenOf(node);
    for (let i = children.length - 1; i >= 0; i -= 1) {
      stack.push({ node: children[i]!, depth: depth + 1 });
    }
  }
}
