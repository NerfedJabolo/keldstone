export const complexManifest = {
  "version": 1,
  "routes": [
    {
      "method": "GET",
      "path": "/empty",
      "operationId": "getEmpty",
      "input": {
        "path": [],
        "query": [],
        "body": null
      },
      "response": {
        "status": 204,
        "body": null
      }
    },
    {
      "method": "POST",
      "path": "/users",
      "operationId": "createUser",
      "input": {
        "path": [],
        "query": [],
        "body": {
          "name": "draft",
          "schema": {
            "kind": "object",
            "fields": [
              {
                "name": "email",
                "optional": true,
                "schema": {
                  "kind": "nullable",
                  "schema": {
                    "kind": "string"
                  }
                }
              },
              {
                "name": "name",
                "optional": false,
                "schema": {
                  "kind": "string"
                }
              }
            ]
          }
        }
      },
      "response": {
        "status": 201,
        "body": {
          "kind": "object",
          "fields": [
            {
              "name": "id",
              "optional": false,
              "schema": {
                "kind": "integer",
                "format": "uint32"
              }
            },
            {
              "name": "name",
              "optional": false,
              "schema": {
                "kind": "string"
              }
            }
          ]
        }
      }
    },
    {
      "method": "DELETE",
      "path": "/users/{id}",
      "operationId": "deleteUser",
      "input": {
        "path": [
          {
            "name": "id",
            "optional": false,
            "repeated": false,
            "schema": {
              "kind": "integer",
              "format": "uint32"
            }
          }
        ],
        "query": [],
        "body": null
      },
      "response": {
        "status": 204,
        "body": null
      }
    },
    {
      "method": "GET",
      "path": "/users/{id}",
      "operationId": "getUser",
      "input": {
        "path": [
          {
            "name": "id",
            "optional": false,
            "repeated": false,
            "schema": {
              "kind": "integer",
              "format": "uint32"
            }
          }
        ],
        "query": [
          {
            "name": "tags",
            "optional": true,
            "repeated": true,
            "schema": {
              "kind": "string"
            }
          },
          {
            "name": "verbose",
            "optional": true,
            "repeated": false,
            "schema": {
              "kind": "boolean"
            }
          }
        ],
        "body": null
      },
      "response": {
        "status": 200,
        "body": {
          "kind": "object",
          "fields": [
            {
              "name": "email",
              "optional": true,
              "schema": {
                "kind": "nullable",
                "schema": {
                  "kind": "string"
                }
              }
            },
            {
              "name": "id",
              "optional": false,
              "schema": {
                "kind": "integer",
                "format": "uint32"
              }
            },
            {
              "name": "metadata",
              "optional": false,
              "schema": {
                "kind": "map",
                "values": {
                  "kind": "string"
                }
              }
            },
            {
              "name": "name",
              "optional": false,
              "schema": {
                "kind": "string"
              }
            },
            {
              "name": "roles",
              "optional": false,
              "schema": {
                "kind": "array",
                "items": {
                  "kind": "enum",
                  "values": [
                    "Admin",
                    "Member"
                  ]
                }
              }
            },
            {
              "name": "status",
              "optional": false,
              "schema": {
                "kind": "union",
                "variants": [
                  {
                    "kind": "object",
                    "fields": [
                      {
                        "name": "kind",
                        "optional": false,
                        "schema": {
                          "kind": "enum",
                          "values": [
                            "active"
                          ]
                        }
                      },
                      {
                        "name": "since",
                        "optional": false,
                        "schema": {
                          "kind": "integer",
                          "format": "uint32"
                        }
                      }
                    ]
                  },
                  {
                    "kind": "object",
                    "fields": [
                      {
                        "name": "kind",
                        "optional": false,
                        "schema": {
                          "kind": "enum",
                          "values": [
                            "suspended"
                          ]
                        }
                      },
                      {
                        "name": "reason",
                        "optional": true,
                        "schema": {
                          "kind": "nullable",
                          "schema": {
                            "kind": "string"
                          }
                        }
                      }
                    ]
                  }
                ]
              }
            }
          ]
        }
      }
    }
  ]
};

function toVersion2() {
  const manifest = structuredClone(complexManifest);
  manifest.version = 2;
  for (const route of manifest.routes) {
    route.summary = null;
    route.description = null;
    route.tags = [];
    route.input.headers = [];
    route.input.cookies = [];
    for (const field of route.input.path) {
      field.constraints = [];
    }
    for (const field of route.input.query) {
      field.constraints = [];
    }
  }
  const getUser = manifest.routes.find(
    (route) => route.operationId === "getUser",
  );
  getUser.summary = "Get one user";
  getUser.description = "Returns one user by id.";
  getUser.tags = ["users", "read"];
  getUser.input.path[0].constraints = [
    { kind: "minimum", value: 1 },
    { kind: "maximum", value: 10 },
  ];
  getUser.input.query[0].constraints = [
    { kind: "max_length", value: 4 },
    { kind: "in", values: ["a", "b"] },
  ];
  getUser.input.headers = [
    {
      name: "x-request-id",
      optional: true,
      repeated: false,
      schema: { kind: "string" },
      constraints: [{ kind: "min_length", value: 2 }],
    },
  ];
  getUser.input.cookies = [
    {
      name: "session",
      optional: true,
      repeated: false,
      schema: { kind: "string" },
      constraints: [{ kind: "format", value: "uuid" }],
    },
  ];
  return manifest;
}

export const complexManifestV2 = toVersion2();

export const fileManifestV3 = {
  version: 3,
  routes: [
    {
      method: "POST",
      path: "/upload",
      operationId: "uploadFile",
      summary: null,
      description: null,
      tags: [],
      input: {
        path: [],
        query: [],
        headers: [],
        cookies: [],
        body: {
          name: "metadata",
          format: "multipart",
          schema: {
            kind: "object",
            fields: [
              { name: "name", optional: false, schema: { kind: "string" } },
            ],
          },
        },
        files: [
          {
            name: "attachments",
            optional: true,
            repeated: true,
            schema: { kind: "file" },
            constraints: [],
          },
          {
            name: "avatar",
            optional: false,
            repeated: false,
            schema: { kind: "file" },
            constraints: [],
          },
        ],
      },
      response: { status: 204, body: null },
    },
  ],
};
