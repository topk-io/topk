import { readFileSync } from "fs";
import { join } from "path";
import { image as dataImage } from "../lib/data";
import { field, filter, fn, match, select } from "../lib/query";
import { image, int, semanticIndex, text } from "../lib/schema";
import { newProjectContext, ProjectContext } from "./setup";

const IMAGES = join(__dirname, "../../assets/test/img");

describe("Semantic Index", () => {
  const contexts: ProjectContext[] = [];

  function getContext(): ProjectContext {
    const ctx = newProjectContext();
    contexts.push(ctx);
    return ctx;
  }

  afterAll(async () => {
    await Promise.all(contexts.map((ctx) => ctx.deleteCollections()));
  });

  test("semantic index schema", async () => {
    const ctx = getContext();
    const collection = await ctx.createCollection("semantic", {
      title: text()
        .required()
        .index(semanticIndex()),
      summary: text()
        .required()
        .index(semanticIndex()),
      published_year: int(),
    });

    for (const field of Object.keys(collection.schema)) {
      expect(field).not.toMatch(/^_/);
    }
  });

  test("semantic index write docs", async () => {
    const ctx = getContext();
    const collection = await ctx.createCollection("semantic", {
      title: text()
        .required()
        .index(semanticIndex()),
      summary: text()
        .required()
        .index(semanticIndex()),
      published_year: int(),
    });

    await ctx.client.collection(collection.name).upsert([
      {
        _id: "catcher",
        title: "The Catcher in the Rye",
        summary: "A story about a young man",
        published_year: 1951,
      },
      {
        _id: "gatsby",
        title: "The Great Gatsby",
        summary: "A story about love and wealth",
        published_year: 1925,
      },
      {
        _id: "moby",
        title: "Moby Dick",
        summary: "A story about a whale",
        published_year: 1851,
      },
      {
        _id: "mockingbird",
        title: "To Kill a Mockingbird",
        summary: "A story about justice",
        published_year: 1960,
      },
      {
        _id: "alchemist",
        title: "The Alchemist",
        summary: "A story about a journey",
        published_year: 1988,
      },
      {
        _id: "harry",
        title: "Harry Potter",
        summary: "A story about magic",
        published_year: 1997,
      },
      {
        _id: "lotr",
        title: "The Lord of the Rings",
        summary: "A story about a ring",
        published_year: 1954,
      },
      {
        _id: "pride",
        title: "Pride and Prejudice",
        summary: "A story about love",
        published_year: 1813,
      },
      {
        _id: "1984",
        title: "1984",
        summary: "A story about dystopia",
        published_year: 1949,
      },
      {
        _id: "hobbit",
        title: "The Hobbit",
        summary: "A story about a hobbit",
        published_year: 1937,
      },
    ]);

    const result = await ctx.client.collection(collection.name).count();
    expect(result).toBe(10);
  });

  test("semantic index query", async () => {
    const ctx = getContext();
    const collection = await ctx.createCollection("semantic", {
      title: text()
        .required()
        .index(semanticIndex()),
      summary: text()
        .required()
        .index(semanticIndex()),
      published_year: int(),
    });

    await ctx.client.collection(collection.name).upsert([
      {
        _id: "catcher",
        title: "The Catcher in the Rye",
        summary: "A story about a young man",
        published_year: 1951,
      },
      {
        _id: "gatsby",
        title: "The Great Gatsby",
        summary: "A story about love and wealth",
        published_year: 1925,
      },
      {
        _id: "moby",
        title: "Moby Dick",
        summary: "A story about a whale",
        published_year: 1851,
      },
    ]);

    const result = await ctx.client
      .collection(collection.name)
      .query(
        select({ sim: fn.semanticSimilarity("title", "dummy") }).topk(
          field("sim"),
          3,
          true
        )
      );

    expect(result.length).toBe(3);
  });

  test("semantic index query with document similarity", async () => {
    const ctx = getContext();
    const collection = await ctx.createCollection("semantic", {
      title: text()
        .required()
        .index(semanticIndex()),
      summary: text()
        .required()
        .index(semanticIndex()),
      published_year: int(),
    });

    await ctx.client.collection(collection.name).upsert([
      {
        _id: "catcher",
        title: "The Catcher in the Rye",
        summary: "A story about a young man",
        published_year: 1951,
      },
      {
        _id: "gatsby",
        title: "The Great Gatsby",
        summary: "A story about love and wealth",
        published_year: 1925,
      },
      {
        _id: "moby",
        title: "Moby Dick",
        summary: "A story about a whale",
        published_year: 1851,
      },
    ]);

    const result = await ctx.client
      .collection(collection.name)
      .query(
        select({
          sim: fn.documentSimilarity("summary", "A story about love"),
        })
          .sort(field("sim"), false)
          .limit(3)
      );

    expect(result.length).toBe(3);
  });

  test("semantic index query with text filter", async () => {
    const ctx = getContext();
    const collection = await ctx.createCollection("semantic", {
      title: text()
        .required()
        .index(semanticIndex()),
      summary: text()
        .required()
        .index(semanticIndex()),
      published_year: int(),
    });

    await ctx.client.collection(collection.name).upsert([
      {
        _id: "catcher",
        title: "The Catcher in the Rye",
        summary: "A story about a young man",
        published_year: 1951,
      },
      {
        _id: "gatsby",
        title: "The Great Gatsby",
        summary: "A story about love and wealth",
        published_year: 1925,
      },
      {
        _id: "moby",
        title: "Moby Dick",
        summary: "A story about a whale",
        published_year: 1851,
      },
      {
        _id: "pride",
        title: "Pride and Prejudice",
        summary: "A story about love",
        published_year: 1813,
      },
    ]);

    const result = await ctx.client.collection(collection.name).query(
      select({ sim: fn.semanticSimilarity("title", "dummy") })
        .filter(match("love", { field: "summary" }))
        .topk(field("sim"), 3, true)
    );

    expect(new Set(result.map((doc) => doc._id))).toEqual(
      new Set(["gatsby", "pride"])
    );
  });

  test("semantic index query with missing index", async () => {
    const ctx = getContext();
    const collection = await ctx.createCollection("semantic", {
      title: text()
        .required()
        .index(semanticIndex()),
      summary: text()
        .required()
        .index(semanticIndex()),
      published_year: int(),
    });

    await expect(
      ctx.client.collection(collection.name).query(
        select({
          sim: fn.semanticSimilarity("published_year", "dummy"),
        }).topk(field("sim"), 3, true)
      )
    ).rejects.toThrow();
  });

  test("semantic index query multiple fields", async () => {
    const ctx = getContext();
    const collection = await ctx.createCollection("semantic", {
      title: text()
        .required()
        .index(semanticIndex()),
      summary: text()
        .required()
        .index(semanticIndex()),
      published_year: int(),
    });

    await ctx.client.collection(collection.name).upsert([
      {
        _id: "catcher",
        title: "The Catcher in the Rye",
        summary: "A story about a young man",
        published_year: 1951,
      },
      {
        _id: "gatsby",
        title: "The Great Gatsby",
        summary: "A story about love and wealth",
        published_year: 1925,
      },
      {
        _id: "moby",
        title: "Moby Dick",
        summary: "A story about a whale",
        published_year: 1851,
      },
      {
        _id: "mockingbird",
        title: "To Kill a Mockingbird",
        summary: "A story about justice",
        published_year: 1960,
      },
      {
        _id: "alchemist",
        title: "The Alchemist",
        summary: "A story about a journey",
        published_year: 1988,
      },
    ]);

    const result = await ctx.client.collection(collection.name).query(
      select({
        title_sim: fn.semanticSimilarity("title", "dummy"),
        summary_sim: fn.semanticSimilarity("summary", "query"),
      }).topk(field("title_sim").add(field("summary_sim")), 5, true)
    );

    expect(result.length).toBe(5);
  });

  test("semantic index query image field", async () => {
    const ctx = getContext();
    const collection = await ctx.createCollection("semantic", {
      title: text()
        .required()
        .index(semanticIndex()),
      image: image().index(semanticIndex()),
    });

    const img = (name: string) => dataImage(readFileSync(join(IMAGES, name)));

    await ctx.client.collection(collection.name).upsert([
      { _id: "mockingbird", title: "To Kill a Mockingbird", image: img("cat.jpg") },
      { _id: "1984", title: "1984", image: img("form.png") },
      { _id: "pride", title: "Pride and Prejudice" },
      { _id: "gatsby", title: "The Great Gatsby", image: img("skier.jpg") },
      { _id: "hobbit", title: "The Hobbit", image: img("trafficjam.jpg") },
      { _id: "alchemist", title: "The Alchemist", image: img("skier.jpg") },
    ]);

    const result = await ctx.client.collection(collection.name).query(
      select({ image_sim: fn.semanticSimilarity("image", "doggo") })
        .sort(field("image_sim"), false)
        .limit(2)
    );

    expect(result.length).toBe(2);
  });

  test("semantic index query with image document similarity", async () => {
    const ctx = getContext();
    const collection = await ctx.createCollection("semantic", {
      image: image().index(semanticIndex()),
    });

    const img = (name: string) => dataImage(readFileSync(join(IMAGES, name)));

    await ctx.client.collection(collection.name).upsert([
      { _id: "cat", image: img("cat.jpg") },
      { _id: "form", image: img("form.png") },
      { _id: "skier", image: img("skier.jpg") },
      { _id: "none" },
    ]);

    const result = await ctx.client.collection(collection.name).query(
      select({ sim: fn.documentSimilarity("image", img("cat.jpg")) })
        .sort(field("sim"), false)
        .limit(1)
    );

    expect(result.map((doc) => doc._id)).toEqual(["cat"]);
  });

  test.each([1, true, null, [1, 2], { a: "b" }, readFileSync(join(IMAGES, "cat.jpg"))])(
    "document similarity rejects invalid doc %#",
    (doc) => {
      expect(() => fn.documentSimilarity("summary", doc as any)).toThrow(
        /^Document must be a string or an image$/
      );
    }
  );

  test.each(["ngram", "none"] as const)(
    "semantic index with %s inverted index rejects text query",
    async (invertedIndex) => {
      const ctx = getContext();
      const collection = await ctx.createCollection("semantic", {
        title: text().index(semanticIndex({ invertedIndex })),
      });

      await expect(
        ctx.client
          .collection(collection.name)
          .query(filter(match("love", { field: "title" })).limit(10))
      ).rejects.toThrow("invalid argument");
    }
  );
});
