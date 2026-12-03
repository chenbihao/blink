// Form controls shared by the center dialog and anchor popovers. Every
// builder takes its parent so the same form can live in either host.

import {button} from "./view.js";
import {tr} from "./strings.js";

export function option(value, text) {
    return new Option(text, String(value));
}

export function control(label, node, parent) {
    const wrapper = document.createElement("label");
    wrapper.textContent = label;
    wrapper.append(node);
    parent.append(wrapper);
    return node;
}

export function number(label, value, minimum, maximum, parent) {
    const input = document.createElement("input");
    Object.assign(input, {type: "number", step: 1, min: minimum, max: maximum, value, required: true});
    return control(label, input, parent);
}

export function name(value, parent) {
    const input = document.createElement("input");
    Object.assign(input, {required: true, maxLength: 128, value});
    return control(tr("name"), input, parent);
}

export function action(label, run, parent) {
    const element = button(label);
    element.addEventListener("click", run);
    parent.append(element);
    return element;
}

export function text(value, parent) {
    const paragraph = document.createElement("p");
    paragraph.textContent = value;
    parent.append(paragraph);
}
