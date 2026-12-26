import assert from "node:assert/strict";

import { contractCases } from "./contract_cases.mjs";

export async function runContractCases(baseUrl) {
  for (const testCase of contractCases) {
    const response = await fetch(`${baseUrl}${testCase.path}`, {
      method: testCase.method,
      headers: testCase.headers,
      body: testCase.body,
    });
    assert.equal(response.status, testCase.status, `${testCase.name}: status`);
    if (testCase.allow !== undefined) {
      const allow = (response.headers.get("allow") ?? "")
        .split(",")
        .map((value) => value.trim())
        .filter((value) => value.length > 0)
        .sort();
      assert.deepEqual([...testCase.allow].sort(), allow, `${testCase.name}: Allow`);
    }
    if (testCase.json !== undefined) {
      assert.match(
        response.headers.get("content-type") ?? "",
        /^application\/json/,
        `${testCase.name}: content type`,
      );
      assert.deepEqual(await response.json(), testCase.json, testCase.name);
    } else if (testCase.problem !== undefined) {
      assert.match(
        response.headers.get("content-type") ?? "",
        /^application\/problem\+json/,
        `${testCase.name}: content type`,
      );
      const problem = await response.json();
      assert.equal(problem.title, testCase.problem.title, testCase.name);
      if (testCase.problem.detail !== undefined) {
        assert.equal(problem.detail, testCase.problem.detail, testCase.name);
      }
    } else if (testCase.problems !== undefined) {
      assert.match(
        response.headers.get("content-type") ?? "",
        /^application\/problem\+json/,
        `${testCase.name}: content type`,
      );
      const problem = await response.json();
      assert.equal(problem.title, "Bad Request", testCase.name);
      assert.equal(problem.errors.length, testCase.problems.length, testCase.name);
      for (const [index, expected] of testCase.problems.entries()) {
        assert.equal(
          problem.errors[index].pointer,
          expected.pointer,
          `${testCase.name}: pointer`,
        );
        assert.equal(
          problem.errors[index].code,
          expected.code,
          `${testCase.name}: code`,
        );
      }
    } else {
      assert.equal(await response.text(), "", `${testCase.name}: body`);
    }
  }
}
