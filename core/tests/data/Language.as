package featureStory_fla {
    import flash.display.MovieClip;
    import flash.display.Sprite;
    import flash.events.Event;
    import flash.geom.Point;
    import flash.utils.Dictionary;

    public dynamic class MainTimeline extends MovieClip {
        public static const LIMIT:int = 7;
        private static var made:Array = [1, 2, 3];
        protected static var total:int = 0;
        public var featureStory:MovieClip;
        public var visibleWidth:Number;
        public var visibleHeight:Number;
        private var count:int = 5;
        private var list:Array = ["a", "b"];
        private var spot:Point = new Point(3, 4);
        private const NAME:String = "lens";
        private var secret:Number = 1.5;
        private var ticks:int = 0;

        public function MainTimeline() {
            super();
            addFrameScript(0, this.frame1);
        }

        public function get size():Number {
            return this.secret * 2;
        }

        public function set size(v:Number):void {
            this.secret = v / 2;
        }

        private static function twice(n:int):int {
            total += n;
            return n * 2;
        }

        private function check(name:String, got:*, want:*):void {
            trace((got === want ? "PASS " : "FAIL ") + name + " got " + got + " want " + want);
        }

        private function sum(first:int, ...more):int {
            var out:int = first;
            for each(var m:int in more) {
                out += m;
            }
            return out;
        }

        private function optional(a:int, b:String = "dflt", c:Boolean = true, d:Number = -2.5):String {
            return a + b + c + d;
        }

        private function args(a:int):int {
            return arguments.length + arguments[0];
        }

        private function tryReturn(log:Array):String {
            try {
                log.push("body");
                return "from try";
            } finally {
                log.push("finally");
            }
            return "no";
        }

        private function tryAll(kind:int):String {
            var out:String = "";
            try {
                out += "t";
                if(kind == 1) {
                    throw new ArgumentError("bad");
                }
                if(kind == 2) {
                    throw new Error("worse");
                }
            } catch(e:ArgumentError) {
                out += "A" + e.message;
            } catch(e:Error) {
                out += "E" + e.message;
            } finally {
                out += "f";
            }
            return out;
        }

        private function tryLoop():String {
            var out:String = "";
            outer: for(var i:int = 0; i < 4; i++) {
                for each(var s:String in ["x", "y", "z"]) {
                    try {
                        if(i == 1) {
                            continue outer;
                        }
                        if(i == 3) {
                            break outer;
                        }
                        if(s == "y") {
                            continue;
                        }
                        out += i + s;
                    } finally {
                        out += ".";
                    }
                }
            }
            return out;
        }

        private function pick(v:*):String {
            switch(v) {
                case 1:
                    return "one";
                case "1":
                    return "text";
                case 2:
                case 3:
                    var r:String = "few";
                    break;
                default:
                    r = "many";
                case 99:
                    r = (r || "") + "!";
            }
            return r;
        }

        private function closures():String {
            var made:Array = [];
            var n:int = 10;
            var add:Function = function(by:int):int {
                n += by;
                return n;
            };
            function inner(p:String):String {
                return p + n + count;
            }
            made.push(add(1), add(2), inner("i"));
            return made.join(",") + "," + n;
        }

        private function nested(a:int):Function {
            return function(b:int):Function {
                return function(c:int):int {
                    return a * 100 + b * 10 + c;
                };
            };
        }

        private function caught():String {
            var f:Function;
            try {
                throw new Error("kept");
            } catch(err:Error) {
                f = function():String {
                    return err.message;
                };
            }
            return f();
        }

        internal function tick(e:Event):void {
            this.ticks++;
            if(this.ticks == 3) {
                removeEventListener(Event.ENTER_FRAME, this.tick);
                this.check("enterframe", this.ticks, 3);
                trace("DONE");
            }
        }

        internal function frame1():* {
            var i:int;
            var s:String;
            var n:Number;
            var o:Object;
            var log:Array = [];
            this.check("field init", this.count, 5);
            this.check("array init", this.list.join("-"), "a-b");
            this.check("object init", this.spot.length, 5);
            this.check("const", this.NAME, "lens");
            this.check("static const", LIMIT, 7);
            this.check("static array", made.length, 3);
            this.check("static call", twice(4) + twice(5), 18);
            this.check("static sum", total, 9);
            this.check("getter", this.size, 3);
            this.size = 9;
            this.check("setter", this.secret, 4.5);
            this.size += 1;
            this.check("setter compound", this.size, 10);
            this.check("rest", this.sum(1, 2, 3, 4), 10);
            this.check("optional", this.optional(1), "1dflttrue-2.5");
            this.check("optional given", this.optional(1, "x", false), "1xfalse-2.5");
            this.check("arguments", this.args(6), 7);
            this.check("post field", this.count++, 5);
            this.check("after post", this.count, 6);
            this.check("pre field", --this.count, 5);
            i = 3;
            this.check("post local", i++ + i, 7);
            this.check("pre local", ++i, 5);
            i += 2.9;
            this.check("int coercion", i, 7);
            i = 7 / 2;
            this.check("int division", i, 3);
            n = 7 / 2;
            this.check("number division", n, 3.5);
            log = [1, 2, 3];
            i = 0;
            log[i++] += 10;
            this.check("index compound", log.join() + i, "11,2,31");
            this.check("index post", log[1]++ + ":" + log[1], "2:3");
            this.check("index post order", log[i++] + log[i], 6);
            this.check("chain", (i = this.count = 4) + i, 8);
            o = {a: 1, "b c": 2, d: {e: [5, 6]}};
            this.check("object", o["b c"] + o.d.e[1], 8);
            delete o.a;
            this.check("delete", "a" in o, false);
            o.n = null;
            this.check("null or", o.n || "dft", "dft");
            this.check("and value", o.d && o.d.e.length, 2);
            this.check("ternary", i > 3 ? i < 4 ? "x" : "y" : "z", "y");
            this.check("not", !(i > 3 && i < 4) || false, true);
            this.check("nan compare", !(NaN < 1), true);
            if(NaN >= 1) {
                this.check("nan branch", 1, 2);
            }
            if(!(NaN >= 1)) {
                this.check("nan else", 1, 1);
            }
            this.check("bits", (5 & 3 | 8) ^ 1, 8);
            this.check("shift", (-16 >> 2) + (-1 >>> 28), 11);
            this.check("not bits", ~5, -6);
            this.check("mod", -7 % 3, -1);
            this.check("typeof", typeof 1 + typeof "s" + typeof o + typeof undefined, "numberstringobjectundefined");
            this.check("is", (this is MovieClip) && !(this.spot is Sprite), true);
            this.check("as", this.spot as Sprite, null);
            this.check("instanceof", log instanceof Array, true);
            this.check("strict", 1 == "1" && 1 !== "1", true);
            this.check("cast int", int("42") + uint(3.7), 45);
            this.check("cast string", String(12) + Number("1.5"), "121.5");
            this.check("big", 4000000000 + 1, 4000000001);
            this.check("text", "q\"\\\né".length, 5);
            s = "";
            for(i = 0; i < 5; i++) {
                if(i == 1) {
                    continue;
                }
                if(i == 4) {
                    break;
                }
                s += i;
            }
            this.check("for", s, "023");
            while(i-- > 0) {
                s += i;
            }
            this.check("while", s, "0233210");
            do {
                i++;
            } while(i < 5);
            this.check("do", i, 5);
            s = "";
            for(var k:String in {only: 1}) {
                s += k;
            }
            this.check("for in", s, "only");
            n = 0;
            for each(var v:Number in [1.5, 2.5]) {
                n += v;
            }
            this.check("for each", n, 4);
            for each(o.slot in [7, 8]) {
            }
            this.check("for each member", o.slot, 8);
            this.check("switch", this.pick(1) + this.pick("1") + this.pick(3) + this.pick(50) + this.pick(99), "onetextfewmany!!");
            log = [];
            this.check("try return", this.tryReturn(log) + log.join(), "from trybody,finally");
            this.check("try none", this.tryAll(0), "tf");
            this.check("try first", this.tryAll(1), "tAbadf");
            this.check("try second", this.tryAll(2), "tEworsef");
            this.check("try loop", this.tryLoop(), "0x..0z..2x..2z..");
            this.check("closures", this.closures(), "11,13,i134,13");
            this.check("nested closures", this.nested(1)(2)(3), 123);
            this.check("caught closure", this.caught(), "kept");
            var vec:Vector.<int> = new Vector.<int>();
            vec.push(3, 4);
            this.check("vector", vec[0] * vec[1], 12);
            var vv:Vector.<Vector.<int>> = new Vector.<Vector.<int>>();
            vv.push(vec);
            this.check("vector nested", vv[0][1], 4);
            var d:Dictionary = new Dictionary();
            d[this] = "me";
            this.check("dictionary", d[this], "me");
            var page:XML = <a id="9"><b>one</b><b>two</b></a>;
            this.check("xml attribute", String(page.@id), "9");
            this.check("xml child", page.b.length(), 2);
            this.check("xml deep", String(page..b[1]), "two");
            this.check("regexp", "a1b22".replace(/[0-9]+/g, "#"), "a#b#");
            this.check("method value", [3, 1, 2].sort(function(a:int, b:int):int {
                return b - a;
            }).join(), "3,2,1");
            with(this.spot) {
                x = 30;
            }
            this.check("with", this.spot.x, 30);
            this.check("super", super.toString(), "[object MainTimeline]");
            this.check("dynamic call", this["twi" + "ddle"] == undefined, true);
            this.check("full name", new flash.geom.Point(1, 2).y, 2);
            this.check("math", Math.max(1, 2, 3), 3);
            void 0;
            addEventListener(Event.ENTER_FRAME, this.tick);
        }
    }
}
