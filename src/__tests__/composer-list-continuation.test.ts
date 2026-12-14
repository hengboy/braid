import { describe, expect, it } from "vitest";
import { continueListPrefix } from "@/features/thread/composerListContinuation";

describe("continueListPrefix", () => {
  it("continues each supported ordered marker", () => {
    expect(continueListPrefix("1. x", 4)).toEqual({
      text: "1. x\n2. ",
      caret: 8,
    });
    expect(continueListPrefix("1) x", 4)).toEqual({
      text: "1) x\n2) ",
      caret: 8,
    });
    expect(continueListPrefix("1、x", 3)).toEqual({
      text: "1、x\n2、 ",
      caret: 7,
    });
    expect(continueListPrefix("a. x", 4)).toEqual({
      text: "a. x\nb. ",
      caret: 8,
    });
    expect(continueListPrefix("A) x", 4)).toEqual({
      text: "A) x\nB) ",
      caret: 8,
    });
  });

  it("continues each supported bullet with the same marker", () => {
    expect(continueListPrefix("- x", 3)).toEqual({ text: "- x\n- ", caret: 6 });
    expect(continueListPrefix("* x", 3)).toEqual({ text: "* x\n* ", caret: 6 });
    expect(continueListPrefix("+ x", 3)).toEqual({ text: "+ x\n+ ", caret: 6 });
  });

  it("carries the number across a digit and the letter across the alphabet", () => {
    expect(continueListPrefix("9. x", 4)).toEqual({
      text: "9. x\n10. ",
      caret: 9,
    });
    expect(continueListPrefix("z. x", 4)).toEqual({
      text: "z. x\na. ",
      caret: 8,
    });
    expect(continueListPrefix("Z) x", 4)).toEqual({
      text: "Z) x\nA) ",
      caret: 8,
    });
  });

  it("copies leading indentation verbatim without nesting further", () => {
    expect(continueListPrefix("  * x", 5)).toEqual({
      text: "  * x\n  * ",
      caret: 10,
    });
    expect(continueListPrefix("\t- x", 4)).toEqual({
      text: "\t- x\n\t- ",
      caret: 8,
    });
  });

  it("splices the continuation at a mid-line caret", () => {
    expect(continueListPrefix("1. abcd", 5)).toEqual({
      text: "1. ab\n2. cd",
      caret: 9,
    });
  });

  it("drops the marker when the line holds only that marker", () => {
    expect(continueListPrefix("3. ", 3)).toEqual({ text: "", caret: 0 });
    expect(continueListPrefix("1. a\n3. ", 8)).toEqual({
      text: "1. a\n",
      caret: 5,
    });
    expect(continueListPrefix("1. a\n  3. ", 10)).toEqual({
      text: "1. a\n  ",
      caret: 7,
    });
  });

  it("clamps a caret outside the text", () => {
    expect(continueListPrefix("1. a", 99)).toEqual({
      text: "1. a\n2. ",
      caret: 8,
    });
    expect(continueListPrefix("1. a", -4)).toBeNull();
  });

  it("leaves anything without a supported marker alone", () => {
    expect(continueListPrefix("plain text", 10)).toBeNull();
    expect(continueListPrefix("一、x", 3)).toBeNull();
    expect(continueListPrefix("① x", 3)).toBeNull();
    expect(continueListPrefix("1. a", 0)).toBeNull();
    expect(continueListPrefix("", 0)).toBeNull();
  });
});
