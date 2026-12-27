// Sent along with each script, so nothing stays behind for the page's own scripts to see or change.

const HIDDEN_TAGS = new Set(["HEAD", "SCRIPT", "STYLE", "NOSCRIPT"]);
const squeeze = (text) => text.replace(/\s+/g, " ").trim().toLowerCase();

// The first match, also inside open shadow roots.
const bySelector = (selector, root = document) => {
    const found = root.querySelector(selector);
    if (found) return found;
    for (const host of root.querySelectorAll("*")) {
        const inner = host.shadowRoot && bySelector(selector, host.shadowRoot);
        if (inner) return inner;
    }
    return null;
};

// The first innermost element that shows the text, in any case and spacing.
const byText = (text) => {
    const wanted = squeeze(text);
    let found = null;
    const read = (element) => {
        if (HIDDEN_TAGS.has(element.tagName)) return "";
        let shown = element.matches("input[type=button], input[type=submit], input[type=reset]") ? element.value : "";
        for (const node of [...(element.shadowRoot?.childNodes ?? []), ...element.childNodes]) {
            if (node.nodeType === Node.TEXT_NODE) shown += node.data;
            if (node.nodeType === Node.ELEMENT_NODE) shown += read(node);
            if (found) return "";
        }
        if (squeeze(shown).includes(wanted)) found = element;
        return shown;
    };
    if (document.documentElement) read(document.documentElement);
    return found;
};

const find = ({ selector, text }) => (selector ? bySelector(selector) : byText(text));

const shownBox = (element) =>
    element.checkVisibility({ visibilityProperty: true }) &&
    [...element.getClientRects()].find((box) => box.width > 0 && box.height > 0);

const isDisabled = (element) => element.matches(":disabled") || element.closest("[aria-disabled=true]") !== null;

// Where to click, or what is still in the way.
const clickPoint = (target) => {
    const element = find(target);
    if (!element) return { problem: "it is not on the page" };
    if (!shownBox(element)) return { problem: "it is not visible" };
    if (isDisabled(element)) return { problem: "it is disabled" };
    element.scrollIntoViewIfNeeded();
    const box = shownBox(element);
    const [x, y] = [box.x + box.width / 2, box.y + box.height / 2];

    let hit = document.elementFromPoint(x, y);
    if (!hit) return { problem: "it is outside the window" };
    for (let inner; (inner = hit.shadowRoot?.elementFromPoint(x, y)) && inner !== hit; ) hit = inner;
    // A label passes the click on to its field.
    let inside = hit.closest("label")?.control === element;
    for (let node = hit; node && !inside; node = node.parentNode ?? node.host) inside = node === element;
    return inside ? { x, y } : { problem: `<${hit.tagName.toLowerCase()}> covers it` };
};

const isField = (element) => element.isContentEditable || element.matches("input, textarea");

// Whether the element can be typed into, or what is still in the way.
const typingState = (target, clear) => {
    const element = find(target);
    if (!element) return { problem: "it is not on the page" };
    if (!shownBox(element)) return { problem: "it is not visible" };
    if (clear && !isField(element)) return { problem: "it is not a text field" };
    if (clear && (isDisabled(element) || element.readOnly)) return { problem: "it cannot be edited" };
    return {};
};

const focusField = (target, clear) => {
    const element = find(target);
    element.focus();
    if (!clear) return;
    if (element.isContentEditable) getSelection().selectAllChildren(element);
    else element.select();
    // Unlike setting the value, this tells the page about the change.
    document.execCommand("delete");
    if (element.value) {
        // Dates, colours and the like have no text to delete.
        element.value = "";
        element.dispatchEvent(new Event("input", { bubbles: true }));
        element.dispatchEvent(new Event("change", { bubbles: true }));
    }
};

// Text cut in the middle of an emoji is not valid Unicode, which breaks the connection's JSON.
const valid = (text) => (text ?? "").toWellFormed();

const elementText = (selector) => {
    const element = bySelector(selector);
    return element && valid(element.innerText ?? element.textContent);
};

const pageText = () => {
    const clone = (document.body ?? document.documentElement).cloneNode(true);
    clone.querySelectorAll("script, style, noscript, svg").forEach((element) => element.remove());
    return valid(clone.innerText || clone.textContent);
};

const pageLinks = (selector, limit) => {
    const scope = (selector && document.querySelector(selector)) || document;
    return [...scope.querySelectorAll("a[href]")].slice(0, limit).map((link) => ({
        text: valid((link.innerText || link.textContent || "").trim().slice(0, 120)),
        href: valid(link.href.baseVal ?? link.href),
    }));
};
